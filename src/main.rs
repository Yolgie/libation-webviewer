use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use libation_webviewer::{
    auth::{self, AuthBackend},
    compatibility::Schema,
    db, routes,
    state::AppState,
};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let addr: SocketAddr = std::env::var("LISTEN_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".into())
        .parse()?;

    let db_path: PathBuf = std::env::var("LIBATION_DB")
        .map_err(|_| "LIBATION_DB env var is required")?
        .into();
    let books_dir: PathBuf = std::env::var("LIBATION_BOOKS")
        .map_err(|_| "LIBATION_BOOKS env var is required")?
        .into();
    let cache_dir: PathBuf = std::env::var("CACHE_DIR")
        .unwrap_or_else(|_| "/cache".into())
        .into();

    if !db_path.exists() {
        warn!(path = %db_path.display(), "LIBATION_DB does not point to an existing file");
    }
    if !books_dir.exists() {
        warn!(path = %books_dir.display(), "LIBATION_BOOKS does not exist; covers will be placeholders");
    }
    tokio::fs::create_dir_all(&cache_dir).await?;

    let enable_admin = env_truthy("ENABLE_ADMIN");
    let admin_password = std::env::var("ADMIN_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty());
    let db_path_rw: Option<PathBuf> = std::env::var("LIBATION_DB_RW")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let allow_unknown_schema = env_truthy("ALLOW_UNKNOWN_SCHEMA");

    if enable_admin {
        match (admin_password.as_ref(), db_path_rw.as_ref()) {
            (None, _) => warn!(
                "ENABLE_ADMIN=true but ADMIN_PASSWORD is unset - the admin surface is open to any request that reaches it"
            ),
            (Some(_), None) => info!(
                "ENABLE_ADMIN=true with ADMIN_PASSWORD set; LIBATION_DB_RW is unset so admin writes will return 503"
            ),
            (Some(_), Some(p)) => {
                info!(path = %p.display(), "ENABLE_ADMIN=true; writable DB path configured")
            }
        }
    } else {
        info!("ENABLE_ADMIN unset; admin surface is not mounted");
    }

    let auth = Arc::new(build_auth(admin_password));

    info!(books_dir = %books_dir.display(), "books directory configured; per-book routes scan it live");

    let db = db::LibraryPool::open(&db_path).map_err(|e| {
        format!(
            "failed to open read-only DB pool at {}: {e}",
            db_path.display()
        )
    })?;

    let admin_writes_allowed = compute_admin_writes_allowed(&db, allow_unknown_schema).await;
    let state = AppState {
        db,
        db_path_rw,
        books_dir,
        cache_dir,
        admin_writes_allowed,
        allow_unknown_schema,
        enable_admin,
        auth,
    };
    let app = routes::router(state);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    info!(%addr, "libation-webviewer listening");
    axum::serve(listener, app).await?;

    Ok(())
}

fn env_truthy(name: &str) -> bool {
    matches!(
        std::env::var(name)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Build the AuthBackend, anchoring its HMAC key in `SESSION_SECRET`
/// if the operator set it. An unset or malformed env falls back to a
/// freshly-generated key — fine for first deploys and dev, but logs a
/// WARN so the operator knows sessions won't survive restart.
fn build_auth(password: Option<String>) -> AuthBackend {
    match std::env::var("SESSION_SECRET")
        .ok()
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match auth::decode_secret(&raw) {
            Some(secret) => {
                info!("SESSION_SECRET loaded; admin sessions will survive restart");
                AuthBackend::with_secret(password, secret)
            }
            None => {
                warn!(
                    "SESSION_SECRET is set but not a 64-char hex string (32 bytes); \
                     generating an ephemeral key instead. Sessions will not survive restart."
                );
                AuthBackend::new(password)
            }
        },
        None => {
            warn!(
                "SESSION_SECRET unset; using an ephemeral HMAC key. \
                 Set SESSION_SECRET (64 hex chars) to keep sessions valid across restarts."
            );
            AuthBackend::new(password)
        }
    }
}

/// Startup gate for the UI and handler. The writable database is checked
/// independently on each request, even if this database is recognized.
async fn compute_admin_writes_allowed(pool: &db::LibraryPool, allow_unknown: bool) -> bool {
    let schema = match pool.ro(|conn| Ok(Schema::inspect(conn))).await {
        Ok(schema) => schema,
        Err(err) => {
            warn!(?err, "startup schema check failed");
            return false;
        }
    };
    let allowed = schema.check(allow_unknown).is_ok();
    if !allowed || matches!(schema, Schema::Unrecognized(_)) {
        warn!(?schema, allow_unknown, allowed, "startup schema check");
    } else {
        info!(?schema, "startup schema recognized");
    }
    allowed
}

#[cfg(test)]
mod tests {
    use super::compute_admin_writes_allowed;
    use rusqlite::Connection;

    #[tokio::test]
    async fn startup_requires_explicit_override_after_a_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let pool = super::db::LibraryPool::open(&db).unwrap();
        assert!(compute_admin_writes_allowed(&pool, false).await);

        Connection::open(&db)
            .unwrap()
            .execute(
                "INSERT INTO __EFMigrationsHistory VALUES ('99999999999999_NewMigration', '9.0.0')",
                [],
            )
            .unwrap();
        assert!(!compute_admin_writes_allowed(&pool, false).await);
        assert!(compute_admin_writes_allowed(&pool, true).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_refuses_a_directory_or_a_database_replaced_after_open() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::db::LibraryPool::open(dir.path()).is_err());
        let db = dir.path().join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let pool = super::db::LibraryPool::open(&db).unwrap();
        std::fs::rename(&db, dir.path().join("old.db")).unwrap();
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        assert!(!compute_admin_writes_allowed(&pool, true).await);
    }

    #[tokio::test]
    async fn startup_override_requires_a_readable_nonblank_migration_id() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        assert!(super::db::LibraryPool::open(&db).is_err());
        assert!(!db.exists(), "startup must not create a missing library");

        let conn = Connection::open(&db).unwrap();
        let pool = super::db::LibraryPool::open(&db).unwrap();
        assert!(!compute_admin_writes_allowed(&pool, true).await);
        conn.execute("CREATE TABLE __EFMigrationsHistory (MigrationId TEXT)", [])
            .unwrap();
        assert!(!compute_admin_writes_allowed(&pool, true).await);
        conn.execute("INSERT INTO __EFMigrationsHistory VALUES ('   ')", [])
            .unwrap();
        assert!(!compute_admin_writes_allowed(&pool, true).await);
    }
}
