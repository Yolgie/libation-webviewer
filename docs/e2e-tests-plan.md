# HTMX browser tests

[The suite](../tests/e2e/test_browser.py) drives the compiled viewer with
Playwright and headless Chrome or Chromium. Python's standard library
provides the test runner, process management and SQLite verification.
The Rust handler tests still cover individual responses. These tests
check what the browser displays after HTMX processes them.

## Run locally

On Linux, install the project's Rust toolchain, `just`, Python 3.11 or
newer with `venv`, and Chrome or Chromium. The runner looks for
`google-chrome` and then `chromium` on PATH. From the repository root run

```sh
just e2e-setup
just e2e
```

Setup installs the [pinned Playwright package](../tests/e2e/requirements.txt)
under `tests/e2e/.venv`. Repeat it after changing the requirements.
If neither browser is on PATH, install Playwright's matching browser with
`tests/e2e/.venv/bin/python -m playwright install --only-shell chromium`.

Run a single test with `just e2e BrowserTests.test_session_loss_with_book_open`.
The browser suite is separate from `just test` and `just ci`.

## Isolation and diagnostics

Each test gets a new browser context, a temporary books directory and
cache, and a private copy of [sample.db](../tests/fixtures/sample.db).
The viewer receives only test settings and binds to an OS-assigned
loopback port. Admin cases use the login form with a fixture password.
Never point this suite at a personal library.

The [browser workflow](../.github/workflows/browser.yaml) runs on PRs
that change the viewer, assets, templates, dependencies, fixtures, test
runner or workflow. It can also be started manually. On failure, read
the assertion and Playwright call log in the job output. The
`browser-requests` artifact retains HTTP method, path and status for
document and HTMX requests for seven days. The same per-test files are
in `target/e2e-results/` locally. Keep credentials, cookies, query strings,
databases, server logs and browser profiles out of artifacts.

## What the tests check

- **Library filters (#53).** Mark a different book as pending in the
  temporary database. Search for Hail Mary, filter to zero results and
  back, navigate Back and Forward, reload, then clear the search with the
  status filter still applied. Check the URL, controls, focus and count.
  Compare visible titles, links and their order against the database for
  both title and length sorting.
- **File refresh.** Add a small audio fixture after opening the book.
  Activate Refresh with Enter, follow the new link, and compare the
  downloaded filename and bytes with the fixture.
- **Startup (#50).** Verify the waiting page and 503, supply the database
  and use Retry in the same tab. Expect HTTP 200 at the unfiltered
  library URL.
- **Admin requeue (#52).** Snapshot every status row before starting the
  viewer. Check a missing writer, logout in another tab, a newer migration,
  a reassigned ASIN, a deleted book and unexpected proxy HTML with both
  502 and 200 responses. Check the submitted book ID, visible recovery
  advice and every column of every status row. An unsuccessful attempt
  must leave those rows intact. On success, the button must be disabled
  during the request and only the selected book's `BookStatus` may change
  to zero.

Wait for the actual response and visible change when extending the suite.
Finding a pre-existing container alone can hide a broken swap.

## Additional manual checks

- Hold the first Back response while navigating Back a second time, then
  release it. Repeat with a search response pending. The last navigation
  should determine the URL, controls and rows. Pressing Enter on an
  applied query should leave the history length unchanged.
- Verify the subsequent download with Libation separately under
  [#70](https://github.com/Yolgie/libation-webviewer/issues/70).
