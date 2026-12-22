use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use libation_webviewer::auth::AuthBackend;
use libation_webviewer::db::LibraryPool;
use libation_webviewer::routes;
use libation_webviewer::state::AppState;
use tower::ServiceExt;

const TEST_ASIN: &str = "TESTBOOK01";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// Lay out a books root with the TESTBOOK01 fixture in a properly-named
/// `[ASIN]` folder under `root`. Returns the books-root path (`<root>/books`).
fn setup_books_dir(root: &Path) -> PathBuf {
    let books = root.join("books");
    let book_folder = books.join(format!("Tiny Test [{}]", TEST_ASIN));
    fs::create_dir_all(&book_folder).unwrap();
    fs::copy(fixture("tiny.m4b"), book_folder.join("tiny.m4b")).unwrap();
    books
}

fn build_state(root: &Path) -> AppState {
    let books_dir = setup_books_dir(root);
    let cache_dir = root.join("cache");
    fs::create_dir_all(&cache_dir).unwrap();
    AppState {
        db: LibraryPool::open(fixture("sample.db")).expect("open test DB pool"),
        db_path_rw: None,
        books_dir,
        cache_dir,
        admin_writes_allowed: true,
        allow_unknown_schema: false,
        enable_admin: false,
        auth: Arc::new(AuthBackend::new(None)),
    }
}

async fn request(state: AppState, uri: &str) -> axum::http::Response<Body> {
    let app = routes::router(state);
    app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn healthz_returns_ok() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/healthz").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn library_list_renders_with_thumbnail_links() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("<h1>Library"));
    assert!(html.contains(r#"src="/books/B08G9RZBTT/thumb""#));
    assert!(html.contains(r#"href="/books/B08G9RZBTT""#));
}

#[tokio::test]
async fn detail_returns_200_with_book_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/B08G9RZBTT").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Project Hail Mary"));
    assert!(html.contains("Andy Weir"));
    assert!(html.contains("Ray Porter"));
    // Cover img and back link should both be present.
    assert!(html.contains(r#"src="/books/B08G9RZBTT/cover""#));
    assert!(html.contains(r#"href="/""#));
}

#[tokio::test]
async fn detail_returns_404_for_unknown_asin() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/NEVERHEARD").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn files_fragment_lists_audio_files() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        &format!("/books/{}/files", TEST_ASIN),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains(&format!("/books/{}/download/tiny.m4b", TEST_ASIN)));
    assert!(html.contains("tiny.m4b"));
    // The fragment wraps its content so HTMX outerHTML swaps land
    // on a stable target across refreshes.
    assert!(html.contains(r#"id="files-list""#));
}

#[tokio::test]
async fn files_fragment_picks_up_files_added_after_startup() {
    // The regression this guards: previously the scan was cached at
    // startup, so a file Libation dropped post-startup stayed invisible
    // until container restart. Now per-book routes re-scan live.
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let new_asin = "POSTSTART1";
    let new_folder = state.books_dir.join(format!("Late Arrival [{}]", new_asin));
    fs::create_dir_all(&new_folder).unwrap();
    // Hit the fragment before any audio file lands.
    let resp = request(state.clone(), &format!("/books/{}/files", new_asin)).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("No audio files found"));

    // Drop an audio file in, hit the fragment again, expect it to show up.
    fs::copy(fixture("tiny.m4b"), new_folder.join("late.m4b")).unwrap();
    let resp = request(state, &format!("/books/{}/files", new_asin)).await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("late.m4b"));
    assert!(html.contains(&format!("/books/{}/download/late.m4b", new_asin)));
}

#[tokio::test]
async fn download_streams_audio_with_attachment_disposition() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        &format!("/books/{}/download/tiny.m4b", TEST_ASIN),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let headers = resp.headers().clone();
    assert_eq!(headers.get("content-type").unwrap(), "audio/mp4");
    let cd = headers
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        cd.contains("attachment"),
        "expected attachment disposition: {}",
        cd
    );
    assert!(cd.contains("tiny.m4b"));

    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let on_disk = std::fs::read(fixture("tiny.m4b")).unwrap();
    assert_eq!(body.as_ref(), on_disk.as_slice());
}

#[tokio::test]
async fn download_unknown_filename_returns_404() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        &format!("/books/{}/download/nope.m4b", TEST_ASIN),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_unknown_asin_returns_404() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        "/books/UNKNOWN0001/download/anything.m4b",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_rejects_path_traversal_attempts() {
    // The handler matches on basename against the live scan, so
    // anything that doesn't look like a known file (path-separator
    // segments included) must 404 rather than escape the books root.
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        &format!("/books/{}/download/..%2Ftiny.m4b", TEST_ASIN),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_serves_files_with_non_ascii_names() {
    // Regression for the original Content-Disposition path: it built
    // the header with the raw filesystem name and only stripped quotes,
    // so a perfectly-valid m4b like "Über.m4b" would 500 because the
    // resulting header value held bytes HeaderValue::from_str rejects.
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let asin = "UNICODE001";
    let folder = state.books_dir.join(format!("Unicode [{}]", asin));
    fs::create_dir_all(&folder).unwrap();
    fs::copy(fixture("tiny.m4b"), folder.join("Über.m4b")).unwrap();

    let resp = request(state, &format!("/books/{}/download/%C3%9Cber.m4b", asin)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cd = resp
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cd.contains(r#"filename="_ber.m4b""#), "got: {cd}");
    assert!(cd.contains("filename*=UTF-8''%C3%9Cber.m4b"), "got: {cd}");
}

#[tokio::test]
async fn download_link_is_stable_when_files_are_reordered() {
    // Regression for the index-based URL trap: with /download/{n}, a
    // stale page that linked index=0 -> "b.m4b" would silently serve
    // "a.m4b" after the live scan picked up a new sibling that sorts
    // first. Now the link names the file, so it either resolves to
    // the original file or 404s.
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let asin = "REORDER001";
    let folder = state.books_dir.join(format!("Reorder [{}]", asin));
    fs::create_dir_all(&folder).unwrap();
    fs::copy(fixture("tiny.m4b"), folder.join("b.m4b")).unwrap();

    // Slip a sibling in that sorts before "b.m4b" — under the old
    // index-keyed scheme this would have shifted b.m4b from index 0
    // to index 1.
    fs::copy(fixture("tiny.m4b"), folder.join("a.m4b")).unwrap();

    let resp = request(state, &format!("/books/{}/download/b.m4b", asin)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cd = resp
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        cd.contains("b.m4b"),
        "filename-keyed URL should still resolve to b.m4b after a.m4b appeared, got {}",
        cd
    );
}

#[tokio::test]
async fn library_list_does_not_double_encode_ampersands() {
    // sample.db subtitles like "Spells, Swords, &amp; Stealth ..." used to
    // render as "&amp;amp;" because the source HTML entities were escaped
    // a second time. After html::decode_entities in the db layer this
    // should reduce to a single &amp; in the rendered HTML.
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/").await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        !html.contains("&amp;amp;"),
        "library HTML still contains double-encoded ampersand"
    );
}

#[tokio::test]
async fn detail_page_strips_html_from_description() {
    // PHM's description in sample.db is raw HTML with <p>/<b>/<i> tags
    // and entity-encoded text. After html::paragraphs the template should
    // render plain prose paragraphs - no escaped tag markers visible to
    // the reader.
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/B08G9RZBTT").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        !html.contains("&lt;p&gt;") && !html.contains("&lt;b&gt;") && !html.contains("&lt;i&gt;"),
        "description HTML still leaks escaped tags from the source"
    );
    // The actual text should be present:
    assert!(html.contains("THE #1"));
    assert!(html.contains("NEW YORK TIMES"));
}

#[tokio::test]
async fn detail_page_renders_supplement_links() {
    // Die Zwerge has one Supplement row in sample.db.
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/B07L8CWQVG").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Supplements"));
    assert!(html.contains(".pdf"));
    assert!(html.contains(r#"target="_blank""#));
    assert!(html.contains(r#"rel="noopener noreferrer""#));
}

#[tokio::test]
async fn detail_page_hides_supplements_section_when_none() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/B08G9RZBTT").await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    // PHM has no supplements - the section should be absent entirely.
    assert!(!html.contains("<h2>Supplements</h2>"));
}

#[tokio::test]
async fn detail_page_has_files_refresh_button() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/books/B08G9RZBTT").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        html.contains(r#"hx-get="/books/B08G9RZBTT/files""#),
        "detail page is missing the Refresh button's hx-get"
    );
    assert!(html.contains(r##"hx-target="#files-list""##));
    assert!(html.contains(">Refresh<"));
}

#[tokio::test]
async fn library_search_filters_to_matches() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/?q=Project+Hail+Mary").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Project Hail Mary"));
    // Other unrelated books should NOT be in the filtered list. Use Dune
    // (also in the sample DB but unrelated to PHM) as the negative case.
    assert!(
        !html.contains("Frank Herbert"),
        "search filter leaked an unrelated book into the result set"
    );
}

#[tokio::test]
async fn library_status_filter_not_downloaded_is_empty_on_sample() {
    // Every book in sample.db has BookStatus=1 (downloaded).
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/?status=not_downloaded").await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        html.contains("No books match"),
        "expected empty-state message"
    );
    // PHM specifically should be filtered out.
    assert!(!html.contains("Project Hail Mary"));
}

#[tokio::test]
async fn library_sort_length_descending() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/?sort=length").await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    // The longest book in sample.db is "Super Powereds: Year 4" (3637 min).
    // It should appear before shorter books.
    let phm_pos = html.find("Project Hail Mary");
    let yr4_pos = html.find("Super Powereds: Year 4");
    assert!(yr4_pos.is_some() && phm_pos.is_some());
    assert!(
        yr4_pos.unwrap() < phm_pos.unwrap(),
        "expected longer book (Year 4 = 3637 min) before shorter (PHM = 970 min)"
    );
}

async fn response_html(resp: axum::http::Response<Body>) -> String {
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn one<'a, 'html>(dom: &'a tl::VDom<'html>, selector: &str) -> &'a tl::HTMLTag<'html> {
    let mut matches = dom.query_selector(selector).expect("valid CSS selector");
    let handle = matches
        .next()
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(matches.next().is_none(), "duplicate {selector}");
    handle.get(dom.parser()).unwrap().as_tag().unwrap()
}

fn attr(tag: &tl::HTMLTag<'_>, name: &str) -> String {
    tag.attributes()
        .get(name)
        .flatten()
        .unwrap_or_else(|| panic!("missing {name}"))
        .as_utf8_str()
        .into_owned()
}

fn check_result_section(dom: &tl::VDom<'_>, count: usize) -> Vec<String> {
    let parser = dom.parser();
    let results = one(dom, "#library-results");
    assert_eq!(results.name().as_utf8_str(), "section");
    let status = one(dom, "#library-count");
    assert_eq!(attr(status, "role"), "status");
    assert!(results
        .query_selector(parser, "#library-count")
        .unwrap()
        .next()
        .is_some());
    let label = match count {
        1 => "1 book".to_owned(),
        n => format!("{n} books"),
    };
    assert_eq!(status.inner_text(parser).trim(), label);
    assert_eq!(results.query_selector(parser, "thead").unwrap().count(), 1);
    let mut ids = Vec::new();
    let mut empty_rows = 0;
    for row in results.query_selector(parser, "tr").unwrap() {
        let row = row.get(parser).unwrap().as_tag().unwrap();
        // The cover and title both link to the same book. Count the row once.
        if let Some(link) = row
            .query_selector(parser, r#"a[href^="/books/"]"#)
            .unwrap()
            .next()
        {
            let href = attr(link.get(parser).unwrap().as_tag().unwrap(), "href");
            ids.push(href.trim_start_matches("/books/").to_owned());
        } else if row.inner_text(parser).contains("No books match") {
            empty_rows += 1;
        }
    }
    assert_eq!(ids.len(), count);
    assert_eq!(empty_rows, usize::from(count == 0));
    ids
}

// The URL pushed by a filter request must reproduce the same results on reload.
async fn check_results(
    state: &AppState,
    query: &str,
    pushed_url: &str,
    count: usize,
) -> Vec<String> {
    let resp = request(state.clone(), &format!("/partial/library{query}")).await;
    assert_eq!(resp.headers()["HX-Push-Url"], pushed_url);
    let fragment = response_html(resp).await;
    let page = response_html(request(state.clone(), pushed_url).await).await;

    let partial = tl::parse(&fragment, Default::default()).unwrap();
    let full = tl::parse(&page, Default::default()).unwrap();
    let mut roots = partial
        .children()
        .iter()
        .filter_map(|h| h.get(partial.parser())?.as_tag());
    assert_eq!(attr(roots.next().unwrap(), "id"), "library-results");
    assert!(roots.next().is_none());
    assert_eq!(
        partial
            .query_selector("form, [hx-swap-oob]")
            .unwrap()
            .count(),
        0
    );
    let ids = check_result_section(&partial, count);
    assert_eq!(ids, check_result_section(&full, count));
    ids
}

#[tokio::test]
async fn resubmitting_filters_refreshes_results_without_pushing_duplicate_history() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let changed = Some("/?q=Hail%20Mary");
    for (current, expected) in [
        ("https://viewer.test/?q=Hail%20Mary", None),
        (
            "https://viewer.test/?status=all&q=Hail+Mary&sort=title",
            None,
        ),
        (
            "https://viewer.test/?q=Hail%20Mary&status=downloaded",
            changed,
        ),
        ("https://viewer.test/", changed),
        ("https://viewer.test/books/B08G9RZBTT", changed),
        ("invalid url", changed),
    ] {
        let req = Request::builder()
            .uri("/partial/library?q=Hail+Mary")
            .header("HX-Current-URL", current)
            .body(Body::empty())
            .unwrap();
        let resp = routes::router(state.clone()).oneshot(req).await.unwrap();
        let pushed = resp
            .headers()
            .get("HX-Push-Url")
            .map(|v| v.to_str().unwrap());
        assert_eq!(pushed, expected, "{current}");
        assert_eq!(resp.headers()["vary"], "HX-Current-URL");
        let html = response_html(resp).await;
        let dom = tl::parse(&html, Default::default()).unwrap();
        assert_eq!(check_result_section(&dom, 1), ["B08G9RZBTT"]);
        assert!(one(&dom, "tbody")
            .inner_text(dom.parser())
            .contains("Project Hail Mary"));
    }
}

#[tokio::test]
async fn partial_library_returns_complete_results_without_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let initial = check_results(&state, "", "/", 64).await;
    let reset = check_results(&state, "?q=&sort=title&status=all", "/", 64).await;
    assert_eq!(initial, reset);
}

#[tokio::test]
async fn partial_library_search_returns_count_and_book_together() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let results = check_results(&state, "?q=Hail+Mary", "/?q=Hail%20Mary", 1).await;
    assert_eq!(results, ["B08G9RZBTT"]);

    check_results(
        &state,
        "?q=Hail+Mary&status=not_downloaded",
        "/?q=Hail%20Mary&status=not_downloaded",
        0,
    )
    .await;
}

#[tokio::test]
async fn partial_library_sort_preserves_filtered_books_and_count() {
    let tmp = tempfile::tempdir().unwrap();
    let state = build_state(tmp.path());
    let mut by_title = check_results(
        &state,
        "?q=Super+Powereds&status=downloaded",
        "/?q=Super%20Powereds&status=downloaded",
        7,
    )
    .await;
    let mut by_length = check_results(
        &state,
        "?q=Super+Powereds&sort=length&status=downloaded",
        "/?q=Super%20Powereds&sort=length&status=downloaded",
        7,
    )
    .await;
    assert_eq!(by_length[0], "B07D82VXBY"); // Super Powereds: Year 4
    assert_ne!(by_title, by_length);
    by_title.sort_unstable();
    by_length.sort_unstable();
    assert_eq!(by_title, by_length);
}

#[tokio::test]
async fn library_status_filters_partition_the_results() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("mixed.db");
    fs::copy(fixture("sample.db"), &path).unwrap();
    let changed = rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE UserDefinedItem SET BookStatus = 0
             WHERE BookId = (SELECT BookId FROM Books WHERE AudibleProductId = ?1)",
            ["B08G9RZBTT"],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let mut state = build_state(tmp.path());
    state.db = LibraryPool::open(&path).unwrap();
    let pending = check_results(
        &state,
        "?status=not_downloaded",
        "/?status=not_downloaded",
        1,
    )
    .await;
    assert_eq!(pending, ["B08G9RZBTT"]);
    let downloaded = check_results(&state, "?status=downloaded", "/?status=downloaded", 63).await;
    assert!(downloaded.iter().all(|id| id != "B08G9RZBTT"));
}

#[tokio::test]
async fn library_query_failure_offers_retry_without_pushing_an_empty_result() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("empty.db");
    rusqlite::Connection::open(&path).unwrap();
    let mut state = build_state(tmp.path());
    state.db = LibraryPool::open(&path).unwrap();
    assert_eq!(
        request(state.clone(), "/healthz").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let page = unavailable_page(&state, "/").await;
    assert!(page.contains("Check the database mount"));

    let resp = request(state, "/partial/library?q=Hail+Mary").await;
    assert!(!resp.headers().contains_key("HX-Push-Url"));
    let html = response_html(resp).await;
    let dom = tl::parse(&html, Default::default()).unwrap();
    one(&dom, "section#library-results");
    one(&dom, "p[role=alert]");
    one(&dom, "button[form=library-filters]");
    assert!(dom.get_element_by_id("library-count").is_none());
    assert!(!html.contains("No books match"));
}

#[tokio::test]
async fn library_renders_filter_form() {
    let tmp = tempfile::tempdir().unwrap();
    let html = response_html(request(build_state(tmp.path()), "/").await).await;
    let dom = tl::parse(&html, Default::default()).unwrap();
    let config = attr(one(&dom, "meta[name=htmx-config]"), "content");
    let config: serde_json::Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["refreshOnHistoryMiss"], true);
    let form = one(&dom, "form#library-filters");
    assert_eq!(attr(form, "hx-history"), "false");
    assert_eq!(attr(form, "hx-get"), "/partial/library");
    assert_eq!(attr(form, "hx-target"), "#library-results");
    assert_eq!(attr(form, "hx-swap"), "outerHTML");
    assert_eq!(one(&dom, "h1").inner_text(dom.parser()).trim(), "Library");
    for selector in ["input[name=q]", "select[name=sort]", "select[name=status]"] {
        assert_eq!(
            form.query_selector(dom.parser(), selector).unwrap().count(),
            1
        );
    }
}

#[tokio::test]
async fn library_preserves_query_in_filter_form() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(
        build_state(tmp.path()),
        "/?q=Andy+Weir&sort=length&status=downloaded",
    )
    .await;
    let html = response_html(resp).await;
    let dom = tl::parse(&html, Default::default()).unwrap();
    assert_eq!(attr(one(&dom, "input[name=q]"), "value"), "Andy Weir");
    one(&dom, "option[value=downloaded][selected]");
    one(&dom, "option[value=length][selected]");
}

#[tokio::test]
async fn pages_include_htmx_and_stylesheet() {
    let tmp = tempfile::tempdir().unwrap();
    let resp = request(build_state(tmp.path()), "/").await;
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains(r#"href="/static/style.css""#));
    assert!(html.contains(r#"src="/static/htmx.min.js""#));
}

async fn unavailable_page(state: &AppState, uri: &str) -> String {
    let resp = request(state.clone(), uri).await;
    assert!(!resp.headers().contains_key("HX-Push-Url"));
    let expected = if uri.starts_with("/partial/") {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    assert_eq!(resp.status(), expected, "{uri}");
    let html = String::from_utf8(
        to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("Library data unavailable"));
    for internal_detail in [
        "SELECT ",
        "LengthInMinutes",
        "no such",
        "SQLite",
        "DB error",
        state.db.db_path().to_str().unwrap(),
    ] {
        assert!(
            !html.contains(internal_detail),
            "{uri} exposed an internal database detail"
        );
    }
    html
}

#[tokio::test]
async fn broken_upgrade_keeps_recovery_advice_and_reports_unready() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("library.db");
    fs::copy(fixture("sample.db"), &path).unwrap();
    let mut state = build_state(tmp.path());
    state.db = LibraryPool::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO __EFMigrationsHistory VALUES ('99999999999999_NewMigration','9.0.0')",
    )
    .unwrap();
    assert_eq!(
        request(state.clone(), "/healthz").await.status(),
        StatusCode::OK
    );
    conn.execute_batch("ALTER TABLE Books RENAME COLUMN LengthInMinutes TO Duration")
        .unwrap();
    for uri in ["/", "/books/B08G9RZBTT", "/partial/library"] {
        let html = unavailable_page(&state, uri).await;
        assert!(html.contains("99999999999999_NewMigration"));
        assert!(html.contains("Upgrade the viewer"));
        assert!(html.contains("recreate the viewer container"));
    }
    assert_eq!(
        request(state, "/healthz").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn readiness_checks_detail_columns_even_for_empty_libraries_without_history() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("library.db");
    fs::copy(fixture("sample.db"), &path).unwrap();
    let mut state = build_state(tmp.path());
    state.db = LibraryPool::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=OFF; DELETE FROM Books; DROP TABLE __EFMigrationsHistory",
    )
    .unwrap();
    assert_eq!(
        request(state.clone(), "/healthz").await.status(),
        StatusCode::OK
    );
    assert_eq!(request(state.clone(), "/").await.status(), StatusCode::OK);
    conn.execute_batch("ALTER TABLE Books RENAME COLUMN Description TO Blurb")
        .unwrap();
    assert_eq!(
        request(state, "/healthz").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stale_pool_requests_a_restart_and_stops_serving_old_books() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("library.db");
    fs::copy(fixture("sample.db"), &path).unwrap();
    let mut state = build_state(tmp.path());
    state.db = LibraryPool::open(&path).unwrap();
    fs::rename(&path, tmp.path().join("old.db")).unwrap();
    fs::copy(fixture("sample.db"), &path).unwrap();
    for uri in ["/books/B08G9RZBTT", "/", "/partial/library"] {
        let html = unavailable_page(&state, uri).await;
        assert!(html.contains("restart the viewer container"));
        assert!(!html.contains("Project Hail Mary"));
    }
    assert_eq!(
        request(state, "/healthz").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}
