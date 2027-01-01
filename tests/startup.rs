//! Exercise startup through the real listener, before an AppState exists.
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use reqwest::{Client, Response, StatusCode};
use tokio::time::sleep;

const BOOK: &str = "/books/B08G9RZBTT";
const REQUEUE: &str = "/books/B08G9RZBTT/requeue";

struct Viewer {
    child: Child,
    client: Client,
    base: String,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Viewer {
    fn start(dir: &Path, admin: bool) -> Self {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let db = dir.join("library.db");
        let child = Command::new(env!("CARGO_BIN_EXE_libation-webviewer"))
            .env_clear()
            .current_dir(dir)
            .env("LISTEN_ADDR", addr.to_string())
            .env("LIBATION_DB", &db)
            .env("LIBATION_DB_RW", &db)
            .env("LIBATION_BOOKS", dir)
            .env("CACHE_DIR", dir.join("cache"))
            .env("ENABLE_ADMIN", admin.to_string())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            child,
            base: format!("http://{addr}"),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
        }
    }

    async fn wait_for_health(&mut self, status: StatusCode, seconds: u64) {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            assert_eq!(
                self.child.try_wait().unwrap(),
                None,
                "viewer exited before serving {status}"
            );
            let result = self
                .client
                .get(format!("{}/healthz", self.base))
                .send()
                .await;
            if result.as_ref().is_ok_and(|r| r.status() == status) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected /healthz {status}, got {result:?}"
            );
            sleep(Duration::from_millis(40)).await;
        }
    }

    async fn get(&self, path: &str, status: StatusCode) -> String {
        let response = self
            .client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}");
        response.text().await.unwrap()
    }

    async fn requeue(&self) -> Response {
        self.client
            .post(format!("{}{REQUEUE}", self.base))
            .header("content-type", "application/x-www-form-urlencoded")
            .body("book_id=16")
            .send()
            .await
            .unwrap()
    }
}

fn mount(dir: &Path) {
    // Publish a complete file, just as a mount would become visible.
    let staging = dir.join("staging.db");
    std::fs::copy("tests/fixtures/sample.db", &staging).unwrap();
    std::fs::rename(staging, dir.join("library.db")).unwrap();
}

#[tokio::test]
async fn missing_library_serves_fallback_then_recovers_in_the_same_process() {
    let dir = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::start(dir.path(), true);
    viewer
        .wait_for_health(StatusCode::SERVICE_UNAVAILABLE, 3)
        .await;
    let page = viewer.get("/", StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(page.contains("Library data unavailable"));
    assert!(page.contains("automatically"));
    assert!(!page.contains(dir.path().to_str().unwrap()));
    assert!(!page.contains("requeue-form"));
    viewer.get("/static/style.css", StatusCode::OK).await;
    let response = viewer.requeue().await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()["x-requeue-result"], "fragment");
    assert!(!dir.path().join("library.db").exists());

    mount(dir.path());
    viewer.wait_for_health(StatusCode::OK, 8).await;
    assert!(viewer
        .get("/", StatusCode::OK)
        .await
        .contains("Project Hail Mary"));
    assert!(viewer
        .get(BOOK, StatusCode::OK)
        .await
        .contains("requeue-form"));
    assert_eq!(viewer.requeue().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn healthy_startup_keeps_admin_routes_disabled() {
    let dir = tempfile::tempdir().unwrap();
    mount(dir.path());
    let mut viewer = Viewer::start(dir.path(), false);
    viewer.wait_for_health(StatusCode::OK, 3).await;
    assert!(viewer
        .get("/", StatusCode::OK)
        .await
        .contains("Project Hail Mary"));
    assert_eq!(viewer.requeue().await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn empty_file_can_be_replaced_before_startup_but_a_live_library_stays_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("library.db");
    std::fs::File::create(&db).unwrap();
    let mut viewer = Viewer::start(dir.path(), false);
    viewer
        .wait_for_health(StatusCode::SERVICE_UNAVAILABLE, 3)
        .await;
    assert_eq!(viewer.requeue().await.status(), StatusCode::NOT_FOUND);
    assert_eq!(std::fs::metadata(&db).unwrap().len(), 0);

    mount(dir.path());
    viewer.wait_for_health(StatusCode::OK, 8).await;
    assert_eq!(viewer.requeue().await.status(), StatusCode::NOT_FOUND);
    std::fs::rename(&db, dir.path().join("old.db")).unwrap();
    mount(dir.path());
    viewer
        .wait_for_health(StatusCode::SERVICE_UNAVAILABLE, 3)
        .await;
    let page = viewer.get("/", StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(page.contains("restart the viewer container"));
    assert!(!page.contains("automatically"));
}

#[tokio::test]
async fn incompatible_initial_library_keeps_upgrade_guidance_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    mount(dir.path());
    let path = dir.path().join("library.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO __EFMigrationsHistory VALUES ('99999999999999_NewMigration', '9.0.0');
        ALTER TABLE Books RENAME COLUMN LengthInMinutes TO Duration",
    )
    .unwrap();
    let mut viewer = Viewer::start(dir.path(), true);
    viewer
        .wait_for_health(StatusCode::SERVICE_UNAVAILABLE, 3)
        .await;
    let page = viewer.get(BOOK, StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(page.contains("99999999999999_NewMigration"));
    assert!(page.contains("Upgrade the viewer"));
    assert!(!page.contains("LengthInMinutes"));
    assert_eq!(
        viewer.requeue().await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    conn.execute_batch("ALTER TABLE Books RENAME COLUMN Duration TO LengthInMinutes")
        .unwrap();
    viewer.wait_for_health(StatusCode::OK, 8).await;
    let page = viewer.get(BOOK, StatusCode::OK).await;
    assert!(page.contains("Project Hail Mary"));
    assert!(page.contains("Upgrade the viewer"));
    assert!(!page.contains("requeue-form"));
    assert_eq!(
        viewer.requeue().await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}
