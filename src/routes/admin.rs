use askama::Template;
use axum::{
    extract::{rejection::FormRejection, Form, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use serde::Deserialize;
use tracing::{error, info, warn};

use crate::auth;
use crate::compatibility::{configured_writer, Issue};
use crate::db::{self, RequeueError};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/login", get(login_form).post(login_submit))
        .route("/admin/logout", post(logout))
        .route("/books/{asin}/requeue", post(requeue))
}

#[derive(Template)]
#[template(path = "admin_login.html")]
struct AdminLoginTemplate<'a> {
    error: Option<&'a str>,
    requires_password: bool,
}

async fn login_form(State(state): State<AppState>) -> Response {
    render(AdminLoginTemplate {
        error: None,
        requires_password: state.auth.requires_password(),
    })
}

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    password: String,
}

async fn login_submit(State(state): State<AppState>, Form(form): Form<LoginForm>) -> Response {
    if !state.auth.verify_password(&form.password) {
        warn!("admin login failed: bad password");
        return (
            StatusCode::UNAUTHORIZED,
            render(AdminLoginTemplate {
                error: Some("Wrong password."),
                requires_password: state.auth.requires_password(),
            }),
        )
            .into_response();
    }
    let token = state.auth.issue_token();
    info!("admin login successful");

    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&auth::make_set_cookie(&token)) {
        headers.insert(header::SET_COOKIE, v);
    }
    // 303 See Other so the browser issues a fresh GET / and the cookie
    // is sent on that follow-up request.
    headers.insert(header::LOCATION, HeaderValue::from_static("/"));
    (StatusCode::SEE_OTHER, headers).into_response()
}

async fn logout() -> Response {
    // Sessions are stateless (signed cookies), so logout is just
    // clearing the cookie at the browser. Nothing to invalidate
    // server-side.
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&auth::make_clear_cookie()) {
        h.insert(header::SET_COOKIE, v);
    }
    h.insert(header::LOCATION, HeaderValue::from_static("/"));
    (StatusCode::SEE_OTHER, h).into_response()
}

#[derive(Template)]
#[template(path = "requeue_result.html")]
struct RequeueResultTemplate<'a> {
    asin: &'a str,
    /// `None` on success, `Some(reason)` for the various failure paths.
    error: Option<&'a str>,
}

#[derive(Deserialize)]
struct RequeueForm {
    book_id: i64,
}

fn stale_book(asin: &str) -> Response {
    error_response(
        StatusCode::CONFLICT,
        asin,
        "This page no longer identifies the same book. Refresh the library and reopen the book before requeuing.",
    )
}

fn missing_book(asin: &str) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        asin,
        "This book is no longer in the library. Refresh the library and select the book again.",
    )
}

async fn requeue(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(asin): Path<String>,
    form: Result<Form<RequeueForm>, FormRejection>,
) -> Response {
    if !state.auth.is_authenticated(&headers) {
        return error_response(
            StatusCode::UNAUTHORIZED,
            &asin,
            "Your admin session is missing or expired. Sign in again, then reopen this book.",
        );
    }
    let db_rw_path =
        match configured_writer(state.admin_writes_allowed, state.db_path_rw.as_deref()) {
            Ok(path) => path.to_owned(),
            Err(issue) => return refused(&asin, issue, None),
        };

    // The form ID is a precondition, never the source of authority for a write.
    let Ok(Form(RequeueForm { book_id })) = form else {
        return stale_book(&asin);
    };
    {
        let asin_for_query = asin.clone();
        match state
            .db
            .ro(move |conn| db::book_id_for_asin(conn, &asin_for_query))
            .await
        {
            Ok(Some(id)) if id == book_id => {}
            Ok(Some(_)) => return stale_book(&asin),
            Ok(None) => return missing_book(&asin),
            Err(db::DbError::Identity(err)) => return refused(&asin, Issue::Identity(err), None),
            Err(db::DbError::Db(rusqlite::Error::QueryReturnedMoreThanOneRow)) => {
                return error_response(
                    StatusCode::CONFLICT,
                    &asin,
                    "Multiple books share this ASIN. Check the library before requeuing.",
                );
            }
            Err(err) => {
                error!(?err, "DB read failed during requeue");
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &asin,
                    "The viewer could not look up this book in the library. Check the database mount and viewer logs.",
                );
            }
        }
    };

    // Open + write the RW handle on the blocking pool. RW connections
    // are not pooled (PLAN.md "Admin-mode mechanics"); we open one,
    // run the single UPDATE, and drop it.
    let target = asin.clone();
    let result = tokio::task::spawn_blocking(move || {
        state
            .db
            .requeue_book(&db_rw_path, &target, book_id, state.allow_unknown_schema)
    })
    .await;

    match result {
        Ok(Ok(())) => {
            info!(%asin, %book_id, "requeue: BookStatus reset to 0");
            requeue_response(StatusCode::OK, &asin, None)
        }
        Ok(Err(RequeueError::Identity(err))) => refused(&asin, Issue::Identity(err), None),
        Ok(Err(RequeueError::Refused(issue, head))) => refused(&asin, issue, head.as_deref()),
        Ok(Err(RequeueError::TargetMissing)) => missing_book(&asin),
        Ok(Err(RequeueError::TargetMismatch)) => stale_book(&asin),
        Ok(Err(RequeueError::RowCount(count))) => {
            warn!(%book_id, count, "requeue rolled back: unexpected status row count");
            let message = if count == 0 {
                "This book has no download status in the writable library. Check the book in Libation."
            } else {
                "This book has multiple download status records. Check the library for duplicates before retrying."
            };
            error_response(StatusCode::CONFLICT, &asin, message)
        }
        Ok(Err(RequeueError::Db(err))) => {
            error!(?err, "requeue transaction failed");
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &asin,
                "The viewer could not update the writable library. Check write permissions on the database and its directory, then check the viewer logs.",
            )
        }
        Err(join_err) => {
            error!(?join_err, "requeue blocking task failed");
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &asin,
                "The viewer could not confirm the update. Check the book status and viewer logs before retrying.",
            )
        }
    }
}

fn refused(asin: &str, issue: Issue, head: Option<&str>) -> Response {
    warn!(?issue, ?head, "requeue refused");
    let status = match issue {
        Issue::Identity(db::IdentityError::WrongMount) | Issue::SideEffects => StatusCode::CONFLICT,
        Issue::HistoryError => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    if let (Issue::UnknownMigration, Some(id)) = (issue, head) {
        return error_response(status, asin, &format!(
            "No changes were made. This viewer does not recognize the writable library schema ({id}). Check that both database mounts point to the same library. {}",
            issue.guidance()
        ));
    }
    error_response(status, asin, issue.guidance())
}

fn render<T: Template>(t: T) -> Response {
    match t.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            error!(?err, "admin template render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "template error").into_response()
        }
    }
}

pub(super) async fn waiting(Path(asin): Path<String>) -> Response {
    error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &asin,
        "Waiting for the Libation database. Reopen this book when the library is available.",
    )
}

fn error_response(status: StatusCode, asin: &str, msg: &str) -> Response {
    requeue_response(status, asin, Some(msg))
}

fn requeue_response(status: StatusCode, asin: &str, error: Option<&str>) -> Response {
    let tpl = RequeueResultTemplate { asin, error };
    match tpl.render() {
        Ok(html) => (status, [("x-requeue-result", "fragment")], Html(html)).into_response(),
        Err(err) => {
            error!(?err, "requeue template render failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
