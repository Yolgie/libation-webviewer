use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use tracing::error;

use crate::db;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/healthz", get(healthz))
}

async fn healthz(State(state): State<AppState>) -> Response {
    match state
        .db
        .ro(|conn| {
            let tx = conn.unchecked_transaction()?;
            db::ping(&tx)
        })
        .await
    {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(err) => {
            error!(?err, "healthz: library read probe failed");
            (StatusCode::SERVICE_UNAVAILABLE, "db unavailable").into_response()
        }
    }
}
