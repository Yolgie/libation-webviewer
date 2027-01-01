use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use libation_webviewer::{
    auth::{self, AuthBackend},
    compatibility::Schema,
    db, routes,
    state::AppState,
};
use tokio::sync::watch;
use tower::ServiceExt;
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

    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(addr = %listener.local_addr()?, "libation-webviewer listening");
    let app = startup(db_path, enable_admin, move |db| async move {
        let admin_writes_allowed = compute_admin_writes_allowed(&db, allow_unknown_schema).await;
        AppState {
            db,
            db_path_rw,
            books_dir,
            cache_dir,
            admin_writes_allowed,
            allow_unknown_schema,
            enable_admin,
            auth,
        }
    })
    .await;
    axum::serve(listener, app).await?;

    Ok(())
}

async fn startup<F>(
    path: PathBuf,
    enable_admin: bool,
    build_state: impl FnOnce(db::LibraryPool) -> F + Send + 'static,
) -> Router
where
    F: std::future::Future<Output = AppState> + Send,
{
    let (publish, mut current) = watch::channel(routes::waiting(enable_admin, Schema::Unreadable));
    tokio::spawn(async move {
        let db = wait_for_library(&path, |schema| {
            let _ = publish.send(routes::waiting(enable_admin, schema));
        })
        .await;
        let _ = publish.send(routes::router(build_state(db).await));
    });

    // Let a healthy first probe finish before serving. A slow mount must
    // never keep HTTP waiting for a pool checkout or a SQLite lock.
    let _ = tokio::time::timeout(Duration::from_millis(250), current.changed()).await;
    // Select per request so existing keep-alive connections see recovery.
    Router::new().fallback_service(tower::service_fn(move |request| {
        current.borrow().clone().oneshot(request)
    }))
}

// Only the first usable library may be adopted automatically. Once the
// viewer serves it, LibraryPool owns identity checks until process exit.
async fn wait_for_library(path: &Path, mut on_failure: impl FnMut(Schema)) -> db::LibraryPool {
    let mut delay = Duration::from_secs(1);
    loop {
        match open_library(path.to_owned()).await {
            Ok(pool) => {
                info!("library is readable, checking requeue compatibility");
                return pool;
            }
            Err((err, schema)) => {
                on_failure(schema);
                warn!(
                    ?err,
                    retry_seconds = delay.as_secs(),
                    "library unavailable at startup, serving HTTP 503 and retrying"
                );
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        }
    }
}

async fn open_library(path: PathBuf) -> Result<db::LibraryPool, (db::DbError, Schema)> {
    let pool = tokio::task::spawn_blocking(move || db::LibraryPool::open(path))
        .await
        .map_err(|err| (db::DbError::Join(err.to_string()), Schema::Unreadable))?
        .map_err(|err| (err, Schema::Unreadable))?;
    // A mount can briefly expose an empty or incomplete SQLite file.
    if let Err(err) = pool.check_readiness().await {
        let schema = pool
            .ro(|conn| Ok(Schema::inspect(conn)))
            .await
            .unwrap_or(Schema::Unreadable);
        return Err((err, schema));
    }
    Ok(pool)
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

    #[tokio::test(start_paused = true)]
    async fn retries_back_off_to_thirty_seconds_and_release_incomplete_files() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let mut last = tokio::time::Instant::now();
        let mut delays = [0, 1, 2, 4, 8, 16, 30, 30].into_iter();
        let pool = super::wait_for_library(&db, |_| {
            let now = tokio::time::Instant::now();
            assert_eq!((now - last).as_secs(), delays.next().unwrap());
            last = now;
            if !db.exists() {
                std::fs::File::create(&db).unwrap();
            } else if delays.len() == 0 {
                std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
            }
        })
        .await;
        assert_eq!(delays.len(), 0);
        pool.check_readiness().await.unwrap();
    }

    #[tokio::test]
    async fn slow_startup_serves_stale_tabs_until_the_state_is_ready() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let db = root.join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let (resume, paused) = tokio::sync::oneshot::channel();
        let app = super::startup(db, true, move |db| async move {
            paused.await.unwrap();
            super::AppState {
                db,
                db_path_rw: None,
                books_dir: root.clone(),
                cache_dir: root,
                admin_writes_allowed: false,
                allow_unknown_schema: false,
                enable_admin: true,
                auth: super::Arc::new(super::AuthBackend::new(None)),
            }
        })
        .await;
        let request = |method: &'static str, uri: &'static str| {
            app.clone().oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        for (method, uri) in [
            ("GET", "/healthz"),
            ("GET", "/"),
            ("POST", "/books/B08G9RZBTT/requeue"),
        ] {
            assert_eq!(
                request(method, uri).await.unwrap().status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        let fragment = request("GET", "/partial/library?q=old").await.unwrap();
        assert_eq!(fragment.status(), StatusCode::OK);
        assert!(!fragment.headers().contains_key("HX-Push-Url"));
        let html = axum::body::to_bytes(fragment.into_body(), 8192)
            .await
            .unwrap();
        assert!(std::str::from_utf8(&html).unwrap().contains("Retry"));

        resume.send(()).unwrap();
        tokio::time::timeout(super::Duration::from_secs(3), async {
            while request("GET", "/healthz").await.unwrap().status() != StatusCode::OK {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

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
