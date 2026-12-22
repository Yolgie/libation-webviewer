use axum::http::HeaderMap;
use serde::Serialize;

use crate::compatibility::{configured_writer, Issue, Schema};
use crate::db;
use crate::state::AppState;

pub const VIEWER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Page-load snapshot of the read-only library. The writable connection
/// still has to verify its own schema and book inside the transaction.
#[derive(Debug)]
pub struct AdminContext {
    enabled: bool,
    logged_in: bool,
    requires_password: bool,
    pub migration: Option<String>,
    pub schema_label: &'static str,
    pub schema_guidance: Option<&'static str>,
    pub warning: Option<&'static str>,
    pub override_active: bool,
}

impl AdminContext {
    /// Keep the migration and content in the same SQLite snapshot, even
    /// when a content query fails partway through assembling the page.
    pub(crate) async fn load<T, F>(
        state: &AppState,
        headers: &HeaderMap,
        read: F,
    ) -> (Self, Result<T, db::DbError>)
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let logged_in = state.auth.is_authenticated(headers);
        let pool = state.db.clone();
        let writer = configured_writer(state.admin_writes_allowed, state.db_path_rw.as_deref())
            .map(std::path::Path::to_owned);
        let enabled = state.enable_admin;
        let observed = state
            .db
            .ro(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let schema = Schema::inspect(&tx);
                let blocked = if enabled {
                    writer
                        .and_then(|path| pool.check_mount(&path).map_err(Issue::Identity))
                        .and_then(|_| schema.check_layout(&tx))
                        .err()
                } else {
                    None
                };
                Ok((schema, blocked, read(&tx)))
            })
            .await;

        let (schema, blocked, result) = match observed {
            Ok((schema, blocked, result)) => (schema, blocked, result.map_err(db::DbError::Db)),
            Err(err) => {
                let issue = match &err {
                    db::DbError::Identity(e) => Issue::Identity(*e),
                    _ => Issue::ReadFailure,
                };
                (Schema::Unreadable, Some(issue), Err(err))
            }
        };
        let blocked = blocked.filter(|issue| *issue != Issue::NoWriter || logged_in);
        let warning = schema.page_issue(blocked, state.allow_unknown_schema);
        // Keep upgrade advice visible even if the operator allows writes.
        let advice = if result.is_err() {
            Some(match blocked {
                Some(issue @ Issue::Identity(db::IdentityError::Replaced)) => issue,
                _ => schema.read_failure(),
            })
        } else {
            schema.page_issue(blocked.filter(|issue| *issue != Issue::NoWriter), false)
        };
        let context = Self {
            enabled,
            logged_in,
            requires_password: state.auth.requires_password(),
            migration: schema.migration().map(str::to_owned),
            schema_label: if result.is_err() {
                "Browsing unavailable"
            } else if advice == Some(Issue::ReadFailure) {
                "Browsing partially unavailable"
            } else if advice == Some(Issue::Startup) {
                "Schema recognized now"
            } else {
                schema.label()
            },
            schema_guidance: advice.map(Issue::guidance),
            warning: if enabled {
                warning.map(Issue::guidance)
            } else {
                None
            },
            override_active: enabled
                && result.is_ok()
                && warning.is_none()
                && matches!(schema, Schema::Unrecognized(_)),
        };
        (context, result)
    }

    pub fn show_requeue_button(&self) -> bool {
        self.enabled && self.logged_in && self.warning.is_none()
    }

    pub fn show_login_link(&self) -> bool {
        self.enabled && self.requires_password && !self.logged_in
    }

    pub fn show_logout_link(&self) -> bool {
        self.enabled && self.requires_password && self.logged_in
    }
}

/// Compact summary used in the library list.
#[derive(Debug, Clone, Serialize)]
pub struct BookView {
    pub book_id: i64,
    pub asin: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub length_minutes: i64,
    pub locale: String,
    pub language: Option<String>,
    pub date_published: Option<String>,
    pub book_status: i32,
    pub is_finished: bool,
    pub date_added: Option<String>,
    pub is_audible_plus: bool,
    pub absent_from_last_scan: bool,
    pub authors: Vec<String>,
    pub narrators: Vec<String>,
}

/// Full per-book record assembled for the detail page.
#[derive(Debug, Clone, Serialize)]
pub struct BookDetail {
    pub view: BookView,
    pub description: String,
    pub publishers: Vec<String>,
    pub series: Vec<SeriesEntry>,
    pub picture_large_id: Option<String>,
    /// External URLs from the `Supplement` table (Audible's
    /// post-purchase PDFs and similar). The viewer surfaces them as
    /// outbound links; it does not fetch or proxy the bytes.
    pub supplements: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesEntry {
    pub name: String,
    pub order: Option<String>,
}
