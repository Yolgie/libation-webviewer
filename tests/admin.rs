use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use libation_webviewer::{auth::AuthBackend, db::LibraryPool, routes, state::AppState};
use rusqlite::types::Value;
use tower::ServiceExt;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// Copy sample.db to a temp file and return both the tempdir guard and
/// the writable path. Drop the guard to clean up.
fn writable_db_copy() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.db");
    std::fs::copy(fixture("sample.db"), &path).unwrap();
    (dir, path)
}

#[allow(clippy::too_many_arguments)]
fn build_state(
    cache_dir: &Path,
    db_path: PathBuf,
    db_path_rw: Option<PathBuf>,
    enable_admin: bool,
    admin_writes_allowed: bool,
    password: Option<String>,
    auth: Option<Arc<AuthBackend>>,
) -> AppState {
    AppState {
        db: LibraryPool::open(&db_path).expect("open test DB pool"),
        db_path_rw,
        books_dir: fixture("."),
        cache_dir: cache_dir.to_path_buf(),
        admin_writes_allowed,
        allow_unknown_schema: false,
        enable_admin,
        auth: auth.unwrap_or_else(|| Arc::new(AuthBackend::new(password))),
    }
}

async fn run(state: AppState, req: Request<Body>) -> axum::http::Response<Body> {
    let app = routes::router(state);
    app.oneshot(req).await.unwrap()
}

// The selected fixture book (Project Hail Mary) has BookId 16.
const SELECTED_BOOK: &str = "book_id=16";

fn submit_book(uri: &str, body: &'static str) -> Request<Body> {
    Request::post(uri)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

fn post(uri: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn admin_routes_404_when_admin_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        false, // enable_admin=false
        true,
        None,
        None,
    );
    let req = Request::builder()
        .uri("/admin/login")
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn login_form_renders_when_enabled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        Some("p".into()),
        None,
    );
    let req = Request::builder()
        .uri("/admin/login")
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Admin login"));
    assert!(html.contains(r#"name="password""#));
}

#[tokio::test]
async fn login_submit_with_right_password_redirects_and_sets_cookie() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        Some("hunter2".into()),
        None,
    );
    let req = Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("password=hunter2"))
        .unwrap();
    let resp = run(state, req).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let cookie = resp.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(cookie.starts_with("lwv_session="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
}

#[tokio::test]
async fn login_submit_with_wrong_password_returns_401() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        Some("hunter2".into()),
        None,
    );
    let req = Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("password=wrong"))
        .unwrap();
    let resp = run(state, req).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_clears_cookie() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        None,
        None,
    );
    let resp = run(state, post("/admin/logout")).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let cookie = resp.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(cookie.contains("Max-Age=0"));
}

#[tokio::test]
async fn requeue_without_auth_returns_401_when_password_required() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        Some(fixture("sample.db")),
        true,
        true,
        Some("p".into()),
        None,
    );
    let resp = run(state, submit_book(REQUEUE, SELECTED_BOOK)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(resp.headers()["x-requeue-result"], "fragment");
    let body = to_bytes(resp.into_body(), 4096).await.unwrap();
    assert!(std::str::from_utf8(&body)
        .unwrap()
        .contains("Sign in again"));
}

#[tokio::test]
async fn requeue_when_writes_not_allowed_returns_503() {
    let (_dir, db) = writable_db_copy();
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        db.clone(),
        Some(db),
        true,
        false, // admin_writes_allowed=false
        None,
        None,
    );
    let resp = run(state, submit_book(REQUEUE, SELECTED_BOOK)).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn requeue_when_rw_path_unset_returns_503() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None, // db_path_rw=None
        true,
        true,
        None,
        None,
    );
    let resp = run(state, submit_book(REQUEUE, SELECTED_BOOK)).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn requeue_unknown_asin_returns_404() {
    let (_dir, db) = writable_db_copy();
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path(), db.clone(), Some(db), true, true, None, None);
    let resp = run(
        state,
        submit_book("/books/NEVERHEARD/requeue", SELECTED_BOOK),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn requeue_anonymous_mode_writes_book_status_to_zero() {
    let (_dir, db) = writable_db_copy();
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        db.clone(),
        Some(db.clone()),
        true,
        true,
        None,
        None,
    );
    let resp = run(state, submit_book(REQUEUE, SELECTED_BOOK)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let conn = rusqlite::Connection::open(&db).unwrap();
    let bs: i64 = conn
        .query_row(
            "SELECT BookStatus FROM UserDefinedItem u \
             JOIN Books b ON u.BookId = b.BookId \
             WHERE b.AudibleProductId = ?1",
            rusqlite::params!["B08G9RZBTT"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bs, 0, "BookStatus should be 0 after requeue");
}

#[tokio::test]
async fn requeue_with_valid_cookie_writes_through() {
    let (_dir, db) = writable_db_copy();
    let tmp = tempfile::tempdir().unwrap();
    let auth = Arc::new(AuthBackend::new(Some("p".into())));
    let token = auth.issue_token();
    let state = build_state(
        tmp.path(),
        db.clone(),
        Some(db.clone()),
        true,
        true,
        None,
        Some(auth),
    );
    let mut req = submit_book(REQUEUE, SELECTED_BOOK);
    req.headers_mut()
        .insert("cookie", format!("lwv_session={token}").parse().unwrap());
    let resp = run(state, req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let conn = rusqlite::Connection::open(&db).unwrap();
    let bs: i64 = conn
        .query_row(
            "SELECT BookStatus FROM UserDefinedItem u \
             JOIN Books b ON u.BookId = b.BookId \
             WHERE b.AudibleProductId = ?1",
            rusqlite::params!["B08G9RZBTT"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bs, 0);
}

#[tokio::test]
async fn library_shows_login_link_when_password_required_and_not_logged_in() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        Some("p".into()),
        None,
    );
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        html.contains(r#"href="/admin/login""#),
        "library page is missing the admin login link"
    );
}

#[tokio::test]
async fn library_shows_logout_when_logged_in() {
    let tmp = tempfile::tempdir().unwrap();
    let auth = Arc::new(AuthBackend::new(Some("p".into())));
    let token = auth.issue_token();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        true,
        None,
        Some(auth),
    );
    let req = Request::builder()
        .uri("/")
        .header("cookie", format!("lwv_session={}", token))
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Admin logout"));
}

#[tokio::test]
async fn library_shows_schema_warning_when_writes_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        true,
        false, // admin_writes_allowed=false
        None,
        None,
    );
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("schema-warn"));
    assert!(html.contains("failed the schema check at startup"));
    let advice = footer(html);
    assert!(advice.contains("Schema recognized now"));
    assert!(advice.contains("Restart the viewer container"));
    assert!(!advice.contains("Upgrade the viewer"));
}

#[tokio::test]
async fn library_hides_admin_nav_when_admin_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        false, // admin off
        true,
        Some("p".into()),
        None,
    );
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(!html.contains(r#"href="/admin/login""#));
    assert!(!html.contains("Admin logout"));
}

#[tokio::test]
async fn detail_shows_requeue_button_when_admin_can_write() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        Some(fixture("sample.db")),
        true,
        true,
        None, // anonymous mode
        None,
    );
    let req = Request::builder()
        .uri("/books/B08G9RZBTT")
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Re-queue for download"));
    assert!(html.contains(r#"hx-post="/books/B08G9RZBTT/requeue""#));
}

#[tokio::test]
async fn detail_hides_requeue_button_when_admin_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        None,
        false,
        true,
        None,
        None,
    );
    let req = Request::builder()
        .uri("/books/B08G9RZBTT")
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(!html.contains("Re-queue for download"));
}

#[tokio::test]
async fn detail_hides_requeue_button_when_not_logged_in() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(
        tmp.path(),
        fixture("sample.db"),
        Some(fixture("sample.db")),
        true,
        true,
        Some("p".into()), // password required, no cookie supplied
        None,
    );
    let req = Request::builder()
        .uri("/books/B08G9RZBTT")
        .body(Body::empty())
        .unwrap();
    let resp = run(state, req).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(!html.contains("Re-queue for download"));
}

const REQUEUE: &str = "/books/B08G9RZBTT/requeue";
const ADVANCE_MIGRATION: &str =
    "INSERT INTO __EFMigrationsHistory VALUES ('99999999999999_NewMigration', '9.0.0')";

fn requeue_state(ro: &Path, rw: &Path) -> AppState {
    build_state(
        ro.parent().unwrap(),
        ro.to_owned(),
        Some(rw.to_owned()),
        true,
        true,
        None,
        None,
    )
}

fn change_fixture(path: &Path, sql: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

type Item = std::collections::BTreeMap<String, Value>;

fn items(path: &Path) -> Vec<Item> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare("SELECT * FROM UserDefinedItem ORDER BY BookId, rowid")
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            row.as_ref()
                .column_names()
                .enumerate()
                .map(|(i, name)| Ok((name.to_string(), row.get(i)?)))
                .collect()
        })
        .unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

async fn assert_rejected(state: AppState, status: StatusCode) -> String {
    assert_request_rejected(state, submit_book(REQUEUE, SELECTED_BOOK), status).await
}

async fn assert_request_rejected(
    state: AppState,
    req: Request<Body>,
    status: StatusCode,
) -> String {
    let ro = state.db.db_path().to_owned();
    let rw = state.db_path_rw.clone().unwrap();
    let before_ro = items(&ro);
    let before_rw = items(&rw);
    let resp = run(state, req).await;
    assert_eq!(resp.status(), status);
    assert_eq!(resp.headers()["x-requeue-result"], "fragment");
    let body = String::from_utf8(to_bytes(resp.into_body(), 4096).await.unwrap().to_vec()).unwrap();
    assert!(body.contains("requeue-error"));
    assert_eq!(items(&ro), before_ro);
    assert_eq!(items(&rw), before_rw);
    body
}

#[tokio::test]
async fn stale_form_cannot_requeue_a_reassigned_asin() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    let page = get_page(&state, "/books/B08G9RZBTT").await;
    assert!(page.contains("Project Hail Mary"));
    change_fixture(
        &db,
        "UPDATE Books SET AudibleProductId = CASE BookId
        WHEN 16 THEN 'B07L8CWQVG' ELSE 'B08G9RZBTT' END WHERE BookId IN (13, 16)",
    );
    for allow in [false, true] {
        state.allow_unknown_schema = allow;
        let body = assert_rejected(state.clone(), StatusCode::CONFLICT).await;
        assert!(body.contains("Refresh the library"));
    }
    let fresh = get_page(&state, "/books/B08G9RZBTT").await;
    assert!(fresh.contains(r#"name="book_id" value="13""#));
    assert!(page.contains(r#"name="book_id" value="16""#));
}

#[tokio::test]
async fn stale_form_cannot_requeue_a_removed_book() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    state.allow_unknown_schema = true;
    let page = get_page(&state, "/books/B08G9RZBTT").await;
    assert!(page.contains("Project Hail Mary"));
    for sql in [
        "UPDATE LibraryBooks SET IsDeleted = 1 WHERE BookId = 16",
        "DELETE FROM LibraryBooks WHERE BookId = 16",
    ] {
        change_fixture(&db, sql);
        let body = assert_rejected(state.clone(), StatusCode::NOT_FOUND).await;
        assert!(body.contains("no longer in the library"));
    }
}

#[tokio::test]
async fn stale_form_requires_one_well_formed_book_id() {
    let (_dir, db) = writable_db_copy();
    let state = requeue_state(&db, &db);
    for req in [
        post(REQUEUE),
        submit_book(REQUEUE, ""),
        submit_book(REQUEUE, "book_id=invalid"),
        submit_book(REQUEUE, "book_id=16&book_id=13"),
        submit_book(REQUEUE, "book_id=13"),
    ] {
        let body = assert_request_rejected(state.clone(), req, StatusCode::CONFLICT).await;
        assert!(body.contains("Refresh the library"));
    }
}

#[tokio::test]
async fn requeue_fails_closed_when_book_lookup_errors() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    change_fixture(
        &db,
        "ALTER TABLE Books RENAME COLUMN AudibleProductId TO LegacyId",
    );
    state.allow_unknown_schema = true;
    let body = assert_rejected(state, StatusCode::INTERNAL_SERVER_ERROR).await;
    assert!(!body.contains("AudibleProductId"));
}

#[tokio::test]
async fn requeue_rejects_trigger_before_it_can_raise_an_error() {
    let (_dir, db) = writable_db_copy();
    change_fixture(
        &db,
        "CREATE TRIGGER fail_after_update AFTER UPDATE OF BookStatus ON UserDefinedItem
         BEGIN SELECT RAISE(FAIL, 'private trigger detail'); END;",
    );
    let body = assert_rejected(requeue_state(&db, &db), StatusCode::CONFLICT).await;
    assert!(body.contains("trigger"));
    assert!(!body.contains("private trigger detail"));
}

#[tokio::test]
async fn requeue_rejects_migration_after_startup() {
    let (_dir, db) = writable_db_copy();
    let state = requeue_state(&db, &db);
    change_fixture(&db, ADVANCE_MIGRATION);
    let body = assert_rejected(state, StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(body.contains("99999999999999_NewMigration"));
    assert!(body.contains("recreate the viewer container"));
    assert!(body.contains("both database mounts"));
}

#[tokio::test]
async fn requeue_rejects_different_book_at_same_id() {
    let (_ro_dir, ro) = writable_db_copy();
    let (_rw_dir, rw) = writable_db_copy();
    change_fixture(
        &rw,
        "UPDATE Books SET AudibleProductId = 'OTHER' WHERE AudibleProductId = 'B08G9RZBTT'",
    );
    let mut state = requeue_state(&ro, &rw);
    let body = assert_rejected(state.clone(), StatusCode::CONFLICT).await;
    assert!(body.contains("both mounts point to the same database"));

    // The requested ASIN now exists but maps to a different numeric ID.
    change_fixture(
        &rw,
        "UPDATE Books SET AudibleProductId = 'B08G9RZBTT' WHERE AudibleProductId = 'B07L8CWQVG'",
    );
    assert_rejected(state.clone(), StatusCode::CONFLICT).await;
    change_fixture(&rw, ADVANCE_MIGRATION);
    state.allow_unknown_schema = true;
    assert_rejected(state, StatusCode::CONFLICT).await;
}

async fn assert_only_target_requeued(state: AppState) {
    let path = state.db_path_rw.clone().unwrap();
    let target: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_one(
            "SELECT BookId FROM Books WHERE AudibleProductId = 'B08G9RZBTT'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    // Compare every column of every row, including IsFinished, Tags and LastDownloaded.
    let mut expected = items(&path);
    assert!(
        expected
            .iter()
            .filter(|row| row["BookStatus"] != Value::Integer(0))
            .count()
            >= 2
    );
    let row = expected
        .iter_mut()
        .find(|row| row["BookId"] == Value::Integer(target))
        .unwrap();
    assert_ne!(row["BookStatus"], Value::Integer(0));
    *row.get_mut("BookStatus").unwrap() = Value::Integer(0);

    let resp = run(state, submit_book(REQUEUE, SELECTED_BOOK)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["x-requeue-result"], "fragment");
    assert_eq!(items(&path), expected);
}

#[tokio::test]
async fn requeue_only_touches_book_status_column() {
    let (_dir, db) = writable_db_copy();
    assert_only_target_requeued(requeue_state(&db, &db)).await;
}

#[tokio::test]
async fn requeue_checks_writable_migration_and_honors_explicit_override() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    change_fixture(&db, ADVANCE_MIGRATION);
    assert_rejected(state.clone(), StatusCode::SERVICE_UNAVAILABLE).await;
    state.allow_unknown_schema = true;
    assert_only_target_requeued(state).await;
}

#[tokio::test]
async fn requeue_rejects_missing_history_even_with_override() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    state.allow_unknown_schema = true;
    change_fixture(&db, "DELETE FROM __EFMigrationsHistory");
    assert_rejected(state.clone(), StatusCode::SERVICE_UNAVAILABLE).await;
    change_fixture(&db, "DROP TABLE __EFMigrationsHistory");
    let body = assert_rejected(state, StatusCode::INTERNAL_SERVER_ERROR).await;
    assert!(!body.contains("__EFMigrationsHistory"));
}

#[tokio::test]
async fn requeue_rejects_ambiguous_asin_on_either_connection() {
    let (_dir, original) = writable_db_copy();
    let (_other_dir, ambiguous) = writable_db_copy();
    change_fixture(
        &ambiguous,
        "UPDATE Books SET AudibleProductId = 'B08G9RZBTT' WHERE AudibleProductId = 'B07L8CWQVG'",
    );
    for (ro, rw) in [
        (&original, &ambiguous),
        (&ambiguous, &original),
        (&ambiguous, &ambiguous),
    ] {
        let mut state = requeue_state(ro, rw);
        assert_rejected(state.clone(), StatusCode::CONFLICT).await;
        state.allow_unknown_schema = true;
        assert_rejected(state, StatusCode::CONFLICT).await;
    }
}

#[tokio::test]
async fn requeue_rolls_back_unexpected_status_row_counts() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    // Simulate a future schema without the primary key on UserDefinedItem.BookId.
    change_fixture(
        &db,
        "
        ALTER TABLE UserDefinedItem RENAME TO OriginalItems;
        CREATE TABLE UserDefinedItem AS SELECT * FROM OriginalItems;
        INSERT INTO UserDefinedItem SELECT * FROM OriginalItems WHERE BookId =
            (SELECT BookId FROM Books WHERE AudibleProductId = 'B08G9RZBTT');
    ",
    );
    change_fixture(&db, ADVANCE_MIGRATION);
    state.allow_unknown_schema = true;
    let body = assert_rejected(state.clone(), StatusCode::CONFLICT).await;
    assert!(body.contains("multiple download status records"));
    change_fixture(
        &db,
        "DELETE FROM UserDefinedItem WHERE BookId =
        (SELECT BookId FROM Books WHERE AudibleProductId = 'B08G9RZBTT')",
    );
    let body = assert_rejected(state, StatusCode::CONFLICT).await;
    assert!(body.contains("no download status"));
}

fn footer(html: &str) -> &str {
    let (_, rest) = html.split_once("<footer>").expect("missing footer");
    rest.split_once("</footer>").expect("unclosed footer").0
}

async fn get_page(state: &AppState, path: &str) -> String {
    let req = Request::builder().uri(path).body(Body::empty()).unwrap();
    let resp = run(state.clone(), req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn pages_recheck_the_readable_schema_without_disabling_browsing() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    let book = "/books/B08G9RZBTT";
    let html = get_page(&state, book).await;
    assert!(html.contains("20260427201829_ReAddCategoryName2"));
    assert!(footer(&html).contains("Recognized for requeue"));
    assert!(!footer(&html).contains("schema-guidance"));
    assert!(html.contains("/static/requeue.js"));
    assert!(html.contains(r#"id="requeue-status" role="status""#));

    change_fixture(&db, ADVANCE_MIGRATION);
    for path in ["/", book] {
        let html = get_page(&state, path).await;
        assert!(html.contains("Project Hail Mary"));
        assert!(html.contains("99999999999999_NewMigration"));
        assert!(html.contains("Unrecognized for requeue"));
        let advice = footer(&html);
        assert!(advice.contains("Upgrade the viewer"));
        assert!(advice.contains("recreate the viewer container"));
        assert!(!advice.contains("Restart the viewer container"));
        assert!(!html.contains("requeue-form"));
    }
    state.allow_unknown_schema = true;
    let html = get_page(&state, book).await;
    assert!(html.contains("Unrecognized for requeue"));
    assert!(html.contains("ALLOW_UNKNOWN_SCHEMA"));
    assert!(footer(&html).contains("Upgrade the viewer"));
    assert!(html.contains("requeue-form"));

    change_fixture(&db, "DROP TABLE __EFMigrationsHistory");
    let html = get_page(&state, book).await;
    let advice = footer(&html);
    assert!(advice.contains("Compatibility unknown"));
    assert!(advice.contains("Check the database mount and migration history"));
    assert!(advice.contains("restart the viewer container"));
    assert!(!advice.contains("Upgrade the viewer"));
    assert!(html.contains("could not read a migration ID"));
    assert!(!html.contains("requeue-form"));
    assert!(!html.contains("__EFMigrationsHistory"));
}

#[tokio::test]
async fn read_only_pages_show_schema_without_offering_a_write() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    state.db_path_rw = None;
    let html = get_page(&state, "/books/B08G9RZBTT").await;
    assert!(html.contains("LIBATION_DB_RW"));
    assert!(!html.contains("requeue-form"));
    state.enable_admin = false;
    let html = get_page(&state, "/").await;
    assert!(footer(&html).contains("Recognized for requeue"));
    assert!(!footer(&html).contains("schema-guidance"));
    assert!(!html.contains("LIBATION_DB_RW"));

    change_fixture(&db, ADVANCE_MIGRATION);
    let html = get_page(&state, "/").await;
    assert!(footer(&html).contains("Upgrade the viewer"));
    assert!(!html.contains("requeue-form"));
}

#[tokio::test]
async fn migration_ids_are_escaped_in_the_footer_and_error_fragment() {
    let (_dir, db) = writable_db_copy();
    let state = requeue_state(&db, &db);
    change_fixture(
        &db,
        "INSERT INTO __EFMigrationsHistory VALUES ('9999_<em>upgrade</em>', '9.0.0')",
    );
    let page = get_page(&state, "/").await;
    let error = assert_rejected(state, StatusCode::SERVICE_UNAVAILABLE).await;
    for html in [page, error] {
        assert!(html.contains("9999_"));
        assert!(!html.contains("<em>upgrade</em>"));
    }
}

#[tokio::test]
async fn identical_copy_is_never_a_valid_write_mount() {
    let (_ro_dir, ro) = writable_db_copy();
    let (_rw_dir, rw) = writable_db_copy();
    let mut state = requeue_state(&ro, &rw);
    assert_rejected(state.clone(), StatusCode::CONFLICT).await;
    state.allow_unknown_schema = true;
    assert_rejected(state.clone(), StatusCode::CONFLICT).await;
    change_fixture(&ro, ADVANCE_MIGRATION);
    assert_rejected(state, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn replaced_library_blocks_existing_pool_until_restart() {
    let (dir, db) = writable_db_copy();
    let state = requeue_state(&db, &db);
    let old = dir.path().join("old.db");
    let before = items(&db);
    std::fs::rename(&db, &old).unwrap();
    std::fs::copy(&old, &db).unwrap();
    change_fixture(
        &db,
        "UPDATE Books SET Title = 'Restored book' WHERE AudibleProductId = 'B08G9RZBTT'",
    );
    assert_rejected(state.clone(), StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(items(&old), before);
    assert!(state
        .db
        .ro(libation_webviewer::db::list_books)
        .await
        .is_err());
    let restarted = requeue_state(&db, &db);
    assert!(get_page(&restarted, "/books/B08G9RZBTT")
        .await
        .contains("Restored book"));
    assert_only_target_requeued(restarted).await;
}

#[tokio::test]
async fn unexpected_trigger_cannot_change_another_status() {
    let (_dir, db) = writable_db_copy();
    change_fixture(
        &db,
        "CREATE TRIGGER extra AFTER UPDATE ON userdefineditem
        BEGIN UPDATE UserDefinedItem SET BookStatus=0 WHERE BookId =
        (SELECT min(BookId) FROM Books WHERE BookId != new.BookId); END",
    );
    let mut state = requeue_state(&db, &db);
    state.allow_unknown_schema = true;
    let body = assert_rejected(state, StatusCode::CONFLICT).await;
    assert!(body.contains("trigger"));
}

#[cfg(unix)]
#[tokio::test]
async fn hard_link_with_different_journal_location_is_rejected() {
    let (_dir, db) = writable_db_copy();
    let other = tempfile::tempdir().unwrap();
    let alias = other.path().join("sample.db");
    std::fs::hard_link(&db, &alias).unwrap();
    assert_rejected(requeue_state(&db, &alias), StatusCode::CONFLICT).await;
}

#[cfg(unix)]
#[tokio::test]
async fn literal_path_with_uri_characters_works_for_the_pool_and_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lib%20?#notes.db");
    std::fs::copy(fixture("sample.db"), &db).unwrap();
    assert_only_target_requeued(requeue_state(&db, &db)).await;
}

#[tokio::test]
async fn wrong_or_missing_writer_keeps_browsing_and_readiness_available() {
    let (dir, db) = writable_db_copy();
    let missing = dir.path().join("unmounted.db");
    for writer in [fixture("sample.db"), missing.clone()] {
        let state = requeue_state(&db, &writer);
        let html = get_page(&state, "/books/B08G9RZBTT").await;
        assert!(html.contains("Project Hail Mary"));
        assert!(footer(&html).contains("both mounts point to the same database"));
        assert!(!html.contains("requeue-form"));
        get_page(&state, "/healthz").await;
    }
    assert!(!missing.exists());
}

#[tokio::test]
async fn incompatible_read_columns_block_requeue_even_with_override() {
    let (_dir, db) = writable_db_copy();
    let mut state = requeue_state(&db, &db);
    change_fixture(&db, "ALTER TABLE Books RENAME COLUMN Description TO Blurb");
    let html = get_page(&state, "/").await;
    assert!(html.contains("Project Hail Mary"));
    assert!(footer(&html).contains("Browsing partially unavailable"));
    let body = assert_rejected(state.clone(), StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(body.contains("Check the database mount"));
    assert!(!body.contains("Description"));
    change_fixture(&db, ADVANCE_MIGRATION);
    state.allow_unknown_schema = true;
    let body = assert_rejected(state, StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(body.contains("Upgrade the viewer"));
}
