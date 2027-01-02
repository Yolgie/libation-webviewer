"""Browser regressions against the real viewer. Run from the repo with just e2e."""

import re
import shutil
import sqlite3
import subprocess
import tempfile
import time
import unittest
from contextlib import closing
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

FIXTURES = Path("tests/fixtures")
VIEWER = Path("target/debug/libation-webviewer").resolve()
ASIN = "B08G9RZBTT"
BOOK = f"/books/{ASIN}"
OTHER_ASIN = "B07L8CWQVG"
PASSWORD = "fixture-only"


class BrowserTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        playwright = cls.enterClassContext(sync_playwright())
        chrome = shutil.which("google-chrome") or shutil.which("chromium")
        cls.browser = playwright.chromium.launch(executable_path=chrome)
        cls.addClassCleanup(cls.browser.close)

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.db = self.root / "library.db"
        self.books = self.root / "books"
        self.books.mkdir()
        self.context = self.browser.new_context()
        self.addCleanup(self.context.close)
        self.page = self.context.new_page()
        self.page.set_default_timeout(10000)
        # Keep a small HTTP timeline for CI. Never save cookies, request
        # bodies, query strings, screenshots, SQLite data or server logs.
        results = Path("target/e2e-results")
        results.mkdir(exist_ok=True)
        log = self.enterContext((results / f"{self.id()}.txt").open("w"))

        def record(response):
            req = response.request
            if req.resource_type in ("document", "xhr"):
                path = urlsplit(response.url).path
                print(req.method, path, response.status, file=log, flush=True)

        self.page.on("response", record)

    def start(self, *, admin=False, writer=False, mounted=True):
        if mounted:
            shutil.copyfile(FIXTURES / "sample.db", self.db)
        # Explicit environment so a developer's real mounts, password and
        # compatibility overrides cannot reach the subprocess.
        env = {
            "LISTEN_ADDR": "127.0.0.1:0",
            "LIBATION_DB": str(self.db),
            "LIBATION_BOOKS": str(self.books),
            "CACHE_DIR": str(self.root / "cache"),
        }
        if admin:
            # Include startup, login and page rendering in the no-write check.
            self.before = self.statuses()
            with closing(sqlite3.connect(self.db)) as conn:
                (self.target,) = conn.execute(
                    "SELECT BookId FROM Books WHERE AudibleProductId = ?", (ASIN,)
                ).fetchone()
            env.update(ENABLE_ADMIN="true", ADMIN_PASSWORD=PASSWORD)
        if writer:
            env["LIBATION_DB_RW"] = str(self.db)

        # Let the OS assign the port and use the listener address the viewer
        # reports. Releasing a reserved port before spawning would race.
        log = self.root / "startup.log"
        with log.open("w") as out:
            self.process = subprocess.Popen(
                [VIEWER], cwd=self.root, env=env, stdout=out, stderr=out
            )
        self.addCleanup(self.stop)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            self.assertIsNone(self.process.poll(), "viewer exited during startup")
            match = re.search(r"127\.0\.0\.1:\d+", log.read_text())
            if match:
                self.base = "http://" + match[0]
                break
            time.sleep(0.05)
        else:
            self.fail("viewer did not report its listening address")
        self.wait_for_health(200 if mounted else 503)

    def stop(self):
        self.process.kill()
        self.process.wait(timeout=5)

    def wait_for_health(self, expected):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            self.assertIsNone(self.process.poll(), "viewer exited")
            response = self.page.request.get(self.base + "/healthz", timeout=2000)
            if response.status == expected:
                return
            time.sleep(0.05)
        self.fail(f"expected /healthz {expected}, got {response.status}")

    def test_library_filters_history_and_reload(self):
        self.start()
        # The fixture has no pending downloads. Give the status filter a
        # positive match outside the search, so "always empty" cannot pass.
        with closing(sqlite3.connect(self.db)) as conn:
            conn.execute(
                "UPDATE UserDefinedItem SET BookStatus=0 WHERE BookId IN "
                "(SELECT BookId FROM Books WHERE AudibleProductId=?)",
                (OTHER_ASIN,),
            )
            conn.commit()
            original = conn.execute(
                "SELECT AudibleProductId, Title, LengthInMinutes FROM Books "
                "JOIN LibraryBooks USING (BookId) WHERE IsDeleted=0 "
                "ORDER BY Title COLLATE NOCASE"
            ).fetchall()

        page = self.page
        page.goto(self.base + "/")
        search = page.get_by_role("searchbox")
        status = page.get_by_label("Status")
        sort = page.get_by_label("Sort")
        results = page.locator("#library-results")
        links = results.locator("tbody tr td:nth-child(2) a:visible")

        def check(url, books, query="", selected="all", order="title"):
            expect(page).to_have_url(self.base + url)
            expect(search).to_have_value(query)
            expect(status).to_have_value(selected)
            expect(sort).to_have_value(order)
            expect(results).to_have_count(1)
            expect(page.locator("#library-count")).to_have_count(1)
            count = "1 book" if len(books) == 1 else f"{len(books)} books"
            counter = results.locator("#library-count")
            expect(counter).to_be_visible()
            expect(counter).to_have_text(count)
            expect(links).to_have_count(len(books))
            actual = links.evaluate_all(
                "links => links.map(link => [link.pathname, link.innerText])"
            )
            expected = [[f"/books/{asin}", title] for asin, title, _ in books]
            self.assertEqual(actual, expected)

        match = [book for book in original if book[0] == ASIN]
        pending = [book for book in original if book[0] == OTHER_ASIN]
        self.assertEqual(len(match), 1)
        self.assertEqual(len(pending), 1)
        check("/", original)
        form = page.locator("#library-filters").element_handle()
        one = "/?q=Hail%20Mary"
        none = one + "&status=not_downloaded"
        search.fill("Hail Mary")
        check(one, match, "Hail Mary")
        expect(search).to_be_focused()
        self.assertTrue(form.evaluate("element => element.isConnected"))
        status.select_option("not_downloaded")
        check(none, [], "Hail Mary", "not_downloaded")
        expect(results.get_by_text("No books match", exact=False)).to_be_visible()
        status.select_option("all")
        check(one, match, "Hail Mary")
        page.go_back()
        check(none, [], "Hail Mary", "not_downloaded")
        page.go_forward()
        check(one, match, "Hail Mary")
        page.reload()
        check(one, match, "Hail Mary")
        status.select_option("not_downloaded")
        check(none, [], "Hail Mary", "not_downloaded")
        search.clear()
        check("/?status=not_downloaded", pending, selected="not_downloaded")
        status.select_option("all")
        check("/", original)
        sort.select_option("length")
        by_length = sorted(original, key=lambda book: book[2], reverse=True)
        check("/?sort=length", by_length, order="length")

    def test_refresh_discovers_a_new_file(self):
        self.start()
        self.page.goto(self.base + BOOK)
        files = self.page.locator("#files-list")
        expect(files).to_contain_text("No audio files")
        folder = self.books / f"Project Hail Mary [{ASIN}]"
        folder.mkdir()
        shutil.copyfile(FIXTURES / "tiny.m4b", folder / "new.m4b")
        with self.page.expect_response(self.base + BOOK + "/files") as response:
            self.page.get_by_role("button", name="Refresh").press("Enter")
        self.assertEqual(response.value.status, 200)
        self.assertEqual(response.value.request.headers.get("hx-request"), "true")
        expect(files).to_have_count(1)
        link = files.get_by_role("link", name="new.m4b")
        expect(link).to_be_visible()
        expect(link).to_have_attribute("href", BOOK + "/download/new.m4b")
        expect(files).not_to_contain_text("No audio files")
        with self.page.expect_download() as download:
            link.press("Enter")
        self.assertEqual(download.value.suggested_filename, "new.m4b")
        self.assertEqual(
            download.value.path().read_bytes(), (FIXTURES / "tiny.m4b").read_bytes()
        )

    def test_late_mount_recovers_without_restart(self):
        self.start(mounted=False)
        self.assertEqual(self.page.goto(self.base).status, 503)
        alert = self.page.get_by_role("alert")
        expect(alert).to_be_visible()
        expect(alert).to_contain_text("automatically", use_inner_text=True)
        self.assertFalse(self.db.exists())
        staging = self.root / "staging.db"
        shutil.copyfile(FIXTURES / "sample.db", staging)
        staging.rename(self.db)
        self.wait_for_health(200)
        with self.page.expect_response(lambda r: r.request.is_navigation_request()) as retry:
            self.page.get_by_role("link", name="Retry library").press("Enter")
        self.assertEqual(retry.value.status, 200)
        expect(self.page).to_have_url(self.base + "/")
        expect(self.page.get_by_role("searchbox")).to_have_value("")
        expect(self.page.get_by_role("link", name="Project Hail Mary")).to_be_visible()

    def open_admin_book(self, *, writer=True):
        self.start(admin=True, writer=writer)
        self.page.goto(self.base + "/admin/login")
        self.page.get_by_label("Password").fill(PASSWORD)
        self.page.get_by_role("button", name="Log in").click()
        expect(self.page.get_by_role("button", name="Admin logout")).to_be_visible()
        self.assertEqual(self.page.goto(self.base + BOOK).status, 200)
        expect(self.page.get_by_role("heading", name="Project Hail Mary")).to_be_visible()
        self.button = self.page.get_by_role("button", name="Re-queue for download")
        self.result = self.page.locator("#requeue-status")
        self.assert_statuses(self.before)
        if writer:
            expect(self.button).to_be_visible()
            expect(self.button).to_be_enabled()

    def assert_requeue_unavailable(self):
        expect(self.button).to_have_count(0)
        actions = self.page.locator('[hx-post$="/requeue"], form[action$="/requeue"]')
        expect(actions).to_have_count(0)

    def statuses(self):
        with closing(sqlite3.connect(self.db)) as conn:
            conn.row_factory = sqlite3.Row
            rows = conn.execute("SELECT * FROM UserDefinedItem ORDER BY BookId, rowid")
            return [dict(row) for row in rows]

    def assert_statuses(self, expected):
        # Report which rows differ without printing the library's metadata.
        actual = self.statuses()
        self.assertEqual(len(actual), len(expected))
        changed = [
            index for index, row in enumerate(actual) if row != expected[index]
        ]
        self.assertEqual(changed, [], "unexpected UserDefinedItem row differences")

    def submit(self, code, *messages, expected_rows=None):
        expect(self.result).to_be_empty()
        expect(self.result).to_have_attribute("role", "status")
        expect(self.result).to_have_attribute("aria-live", "polite")
        with self.page.expect_response(self.base + BOOK + "/requeue") as response:
            self.button.press("Enter")
        request = response.value.request
        self.assertEqual(request.method, "POST")
        self.assertEqual(request.headers.get("hx-request"), "true")
        form = parse_qs(request.post_data or "")
        self.assertEqual(form.get("book_id"), [str(self.target)])
        self.assertEqual(response.value.status, code)
        expect(self.result).to_be_visible()
        for message in messages:
            expect(self.result).to_contain_text(message, use_inner_text=True)
        expect(self.button).to_be_enabled()
        self.assert_statuses(self.before if expected_rows is None else expected_rows)

    def test_missing_writer(self):
        self.open_admin_book(writer=False)
        self.assert_requeue_unavailable()
        warning = self.page.locator(".schema-warn")
        expect(warning).to_be_visible()
        expect(warning).to_contain_text("configure LIBATION_DB_RW", use_inner_text=True)

    def test_session_loss_with_book_open(self):
        self.open_admin_book()
        other_tab = self.context.new_page()
        other_tab.goto(self.base)
        other_tab.get_by_role("button", name="Admin logout").click()
        expect(other_tab.get_by_role("link", name="Admin login")).to_be_visible()
        self.submit(401, "Sign in again", "reopen this book")

    def test_upgrade_with_book_open(self):
        self.open_admin_book()
        migration = "99999999999999_NewMigration"
        with closing(sqlite3.connect(self.db)) as conn:
            conn.execute(
                "INSERT INTO __EFMigrationsHistory VALUES (?, '9.0.0')", (migration,)
            )
            conn.commit()
        self.submit(503, "Upgrade the viewer", migration)
        self.assertEqual(self.page.reload().status, 200)
        footer = self.page.locator("footer")
        expect(footer).to_be_visible()
        for message in (migration, "Unrecognized for requeue", "Upgrade the viewer"):
            expect(footer).to_contain_text(message, use_inner_text=True)
        self.assert_requeue_unavailable()
        self.assert_statuses(self.before)

    def test_reassigned_asin_with_page_open(self):
        self.open_admin_book()
        with closing(sqlite3.connect(self.db)) as conn:
            swapped = conn.execute(
                "UPDATE Books SET AudibleProductId = CASE AudibleProductId "
                "WHEN :original THEN :other ELSE :original END "
                "WHERE AudibleProductId IN (:original, :other)",
                {"original": ASIN, "other": OTHER_ASIN},
            )
            self.assertEqual(swapped.rowcount, 2)
            conn.commit()
        self.submit(409, "no longer identifies the same book", "Refresh the library")

    def test_deleted_book_with_page_open(self):
        self.open_admin_book()
        with closing(sqlite3.connect(self.db)) as conn:
            deleted = conn.execute(
                "UPDATE LibraryBooks SET IsDeleted=1 WHERE BookId=? AND IsDeleted=0",
                (self.target,),
            )
            self.assertEqual(deleted.rowcount, 1)
            conn.commit()
        self.submit(404, "no longer in the library", "Refresh the library")

    def assert_proxy_response_rejected(self, code):
        self.page.route(
            "**/requeue",
            lambda route: route.fulfill(
                status=code, content_type="text/html", body="<p>upstream details</p>"
            ),
            times=1,
        )
        self.submit(code, "Could not confirm", "check its status before trying again")
        expect(self.page.locator("body")).not_to_contain_text("upstream details")

    def test_proxy_error_is_not_injected(self):
        self.open_admin_book()
        # HTMX normally ignores 502 but would swap an unmarked 200 response.
        self.assert_proxy_response_rejected(502)
        self.page.reload()
        self.assert_proxy_response_rejected(200)

    def test_requeue_changes_only_the_selected_status(self):
        self.open_admin_book()
        expected = [row.copy() for row in self.before]
        (selected,) = [row for row in expected if row["BookId"] == self.target]
        self.assertNotEqual(selected["BookStatus"], 0)
        selected["BookStatus"] = 0

        # Inspect the in-flight UI before letting the real POST reach SQLite.
        disabled = []

        def observe(route):
            disabled.append(self.button.is_disabled())
            route.continue_()

        self.page.route("**/requeue", observe)
        self.submit(200, f"Queued {ASIN} for re-download", expected_rows=expected)
        self.assertEqual(disabled, [True])


if __name__ == "__main__":
    unittest.main()
