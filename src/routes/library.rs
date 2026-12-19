use askama::Template;
use axum::{
    extract::{Query, State},
    http::{header::VARY, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use tracing::error;

use crate::db::{self, DbError, LibraryPool};
use crate::query::{apply, LibraryQuery};
use crate::state::AppState;
use crate::view::{AdminContext, BookView};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(library_list))
        .route("/partial/library", get(library_results))
}

async fn library_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LibraryQuery>,
) -> Response {
    let admin = AdminContext::from_state(&state, &headers);
    match load_filtered(&state.db, &q).await {
        Ok(books) => render_template(LibraryTemplate {
            books: &books,
            q: &q,
            admin,
        }),
        Err(err) => {
            error!(?err, "DB unavailable; serving degraded library page");
            render_template(ErrorDbTemplate {
                reason: err.to_string(),
            })
        }
    }
}

async fn library_results(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LibraryQuery>,
) -> Response {
    match load_filtered(&state.db, &q).await {
        Ok(books) => {
            let mut resp = render_template(LibraryResultsTemplate { books: &books });
            // Enter and Retry can resubmit the current filters. Refresh the
            // results without adding another Back step for the same query.
            resp.headers_mut()
                .append(VARY, HeaderValue::from_static("HX-Current-URL"));
            let url = q.url_querystring();
            if current_library_url(&headers).as_deref() != Some(url.as_str()) {
                if let Ok(val) = HeaderValue::from_str(&url) {
                    resp.headers_mut().insert("HX-Push-Url", val);
                }
            }
            resp
        }
        Err(err) => {
            error!(?err, "DB unavailable in partial route");
            // HTMX swaps the error into the results section on a 200 response.
            // Leave the last successful URL intact so the user can retry.
            render_template(LibraryErrorTemplate)
        }
    }
}

fn current_library_url(headers: &HeaderMap) -> Option<String> {
    let uri = headers
        .get("HX-Current-URL")?
        .to_str()
        .ok()?
        .parse::<Uri>()
        .ok()?;
    if uri.path() != "/" {
        return None;
    }
    // Normalize form encoding, parameter order and explicit defaults.
    let Query(query) = Query::<LibraryQuery>::try_from_uri(&uri).ok()?;
    Some(query.url_querystring())
}

async fn load_filtered(pool: &LibraryPool, q: &LibraryQuery) -> Result<Vec<BookView>, DbError> {
    let books = pool.ro(db::list_books).await?;
    Ok(apply(books, q))
}

fn render_template<T: Template>(t: T) -> Response {
    match t.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            error!(?err, "template render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "template error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "library.html")]
pub struct LibraryTemplate<'a> {
    pub books: &'a [BookView],
    pub q: &'a LibraryQuery,
    pub admin: AdminContext,
}

#[derive(Template)]
#[template(path = "library_results.html")]
pub struct LibraryResultsTemplate<'a> {
    pub books: &'a [BookView],
}

#[derive(Template)]
#[template(path = "library_error.html")]
struct LibraryErrorTemplate;

#[derive(Template)]
#[template(path = "error_db.html")]
pub struct ErrorDbTemplate {
    pub reason: String,
}

/// Status-label helper exposed to templates as `self::status_label(...)`.
///
/// Askama passes struct fields by reference into function calls, so this
/// takes `&i32` rather than `i32` to keep the template syntax simple.
pub fn status_label(book_status: &i32) -> &'static str {
    match *book_status {
        0 => "Not downloaded",
        1 => "Downloaded",
        2 => "Error",
        3 => "Partial",
        _ => "Unknown",
    }
}
