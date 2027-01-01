pub mod admin;
pub mod book;
pub mod health;
pub mod library;
pub mod static_route;

use axum::{
    http::StatusCode,
    routing::{get, post},
    Router,
};

use crate::compatibility::Schema;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let mut router = Router::new()
        .merge(health::routes())
        .merge(library::routes())
        .merge(book::routes())
        .merge(static_route::routes());
    // The admin routes are absent entirely (not just 403) when admin
    // mode is off, per PLAN.md.
    if state.enable_admin {
        router = router.merge(admin::routes());
    }
    router.with_state(state)
}

/// No AppState or database handles are available to these handlers.
pub fn waiting(enable_admin: bool, schema: Schema) -> Router {
    let mut waiting = Router::new()
        .merge(static_route::routes())
        .route("/", get(library::waiting))
        .route("/books/{asin}", get(library::waiting))
        .route("/partial/library", get(library::waiting_results))
        .route(
            "/healthz",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, "db unavailable") }),
        );
    if enable_admin {
        waiting = waiting.route("/books/{asin}/requeue", post(admin::waiting));
    }
    waiting.with_state(std::sync::Arc::new(schema))
}
