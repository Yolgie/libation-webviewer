# End-to-end HTMX test plan

Status: not started. This file captures the design so a future slice
can pick it up without re-discovering the trade-offs.

## Gap

The integration tests in `tests/handlers.rs` and `tests/admin.rs` cover
the HTTP layer: they render templates, inspect status codes, and
string-match on the HTML for HTMX attributes (`hx-get`, `hx-target`,
`hx-post`) and the `HX-Push-Url` response header. That gives us
confidence that the server *emits* the right HTMX wiring.

What those tests cannot verify:

- The browser actually performs the swap when the user interacts.
- The swapped fragment slots into the correct target without breaking
  the surrounding DOM.
- `HX-Push-Url` updates the address bar, and a refresh reproduces the
  filtered view.
- The HTMX library version we ship (embedded from `assets/` via
  `rust-embed`, served from `/static/htmx.min.js`) is compatible with
  the attributes we emit.
- CSS / progressive-enhancement: the page is still usable with JS off
  (a stated v1 nice-to-have).

A real browser is the only way to close this gap.

## Approaches

### Option A — fantoccini (Rust + geckodriver)

- WebDriver client written in Rust.
- Talks to a `geckodriver` (Firefox) or `chromedriver` (Chromium)
  process.
- Tests live in `tests/e2e/` and run under `cargo test`.
- Dev/CI must provide the driver binary and a headless browser.

Pros: stays in the Rust toolchain; tests run with the existing
`cargo test` / `just test` flow; no Node dependency.

Cons: smaller ecosystem than playwright; fewer affordances for
flakiness (auto-wait, retries, traces).

### Option B — playwright (Node + Chromium/Firefox/WebKit)

- Mature browser-automation library; bundles its own browser binaries.
- Tests live in a top-level `e2e/` directory and run with
  `npx playwright test`.
- Dev/CI must provide Node and let playwright install its browsers.

Pros: best-in-class debugging (trace viewer, video on failure,
auto-wait); cross-browser; large community.

Cons: introduces Node to the dev and CI matrix; second test runner to
keep working.

### Recommendation

Start with **fantoccini**. Two reasons:

1. The crate ships as a single Rust binary; adding Node to CI for a
   handful of smoke tests is heavy.
2. The behaviour we want to verify is narrow — HTMX swaps and address
   bar updates — and fantoccini's `WebDriver::find` / `wait_for_find`
   covers it without needing playwright's richer toolkit.

Revisit if the suite grows past ~10 cases or we start needing trace
artifacts on flakes.

## Recommended starter scope

Three smoke tests that mirror the existing handler-level coverage but
verify the browser-side outcome:

1. **[Library filter swap](#library-filter-regression).** Verify that
   the count, rows and browser URL agree through successive swaps and
   history navigation.
2. **Detail page Refresh button.** Load `/books/{asin}`. The files
   list is server-rendered inline as `#files-list` (the template
   `{% include "files_fragment.html" %}`s on first paint, so there
   is no deferred load to assert), so the browser-level value-add is
   the manual Refresh button: click it and assert that the
   `outerHTML` swap re-renders `#files-list` with the current
   on-disk file set — e.g. drop a new audio file into the books dir
   mid-test and confirm it appears after the click.
3. **Admin requeue swap.** Log in with the test password, click the
   requeue button on a detail page, confirm `#requeue-status`
   receives the success fragment (the template returns just a
   success/error message; `hx-swap="innerHTML"` on `#requeue-status`
   is the only thing that updates). Then verify the DB row shows
   `BookStatus = 0`. Check that the button is disabled while the
   request is in flight. Open another book and advance the migration
   in the temporary database before clicking requeue. Confirm HTTP 503,
   a visible upgrade message with the migration ID and unchanged statuses.
   Reload and verify the footer shows an unrecognized schema and the
   requeue button is hidden. Also check a missing writable mount, an
   expired session and an unexpected proxy response.
   With a detail page open, reassign its ASIN to a different book and
   submit the original form. Expect 409 and a prompt to refresh. Repeat
   with the selected book marked deleted and expect 404. Verify that
   both requests leave all status rows unchanged.

Each test boots the same `routes::router(state)` we already use in
handler tests, against a fixture DB and a tempdir books root, on a
random port. The test then drives the browser at
`http://127.0.0.1:<port>/`.

### Library filter regression

Use a fresh browser profile and an isolated copy of the sample library.
Exercise the real filter form with the bundled HTMX script. Wait for
the expected URL and visible results after each action. A fixed delay
or finding an already present section can miss a failed swap.

1. Open `/`, record the initial book IDs and type `Hail Mary`. Check
   that the search field retains focus, the query is in the URL and
   “1 book” appears above Project Hail Mary. Confirm the original form
   is still present so a full page navigation cannot mask a broken swap.
2. Select Not downloaded. Both filters should appear in the URL. Expect
   “0 books”, the empty message and no book rows. Switch back to All
   and check that the single match returns.
3. Clear the search. Expect `/` and the initial IDs. Sort by Length and
   verify that Year 4 moves ahead of Project Hail Mary while the count
   and set of IDs stay the same.
4. Use Back and Forward to revisit recorded states. Reload the one-book
   URL. At each step compare the URL, search text, selected filters, count
   and ordered IDs with the corresponding original state.

Also check history when requests overlap. Hold the first Back response
while navigating Back a second time, then release it. Repeat with a
pending search response while navigating Back. In both cases the last
navigation must determine the URL, filters and rows. Pressing Enter on
an already applied search must leave the history length unchanged and
one Back action must return to the previous distinct query.

After every successful transition, locate the new `#library-results`.
Check that the page has exactly one results section and one
`#library-count` inside it. Compare the count with the number of rows
containing book links, excluding the empty message row.

## CI / dev environment changes

- `Justfile`: add a `just e2e` recipe that starts `geckodriver` and
  runs `cargo test --test e2e -- --test-threads=1`.
- `.github/workflows/`: a separate job that installs Firefox +
  geckodriver before running `just e2e`. Keep it off the critical
  `just test` path so a flaky browser test doesn't block normal PRs;
  fail the e2e job non-blocking until it has been stable for a week.
- `mise.toml`: pin the geckodriver version so local and CI stay in
  sync.

## File layout

Cargo discovers integration tests by file, not by directory. A bare
`tests/e2e/` folder will not produce a `cargo test --test e2e`
target on its own — Cargo needs *either* a single `tests/e2e.rs`
file, a `tests/e2e/main.rs` entry point, or an explicit `[[test]]`
block in `Cargo.toml` that points at one. The recipe in the next
section assumes `--test e2e`, so we need the entry point.

Recommended layout (single binary, sub-files as modules):

```
tests/
  e2e/
    main.rs          declares `mod common; mod library; mod detail;
                     mod admin;` so all scenarios link into one
                     `e2e` test binary
    common.rs        boots router on random port, opens fantoccini
                     client, returns (client, base_url, teardown)
    library.rs       library filter swap test
    detail.rs        Refresh-button swap test
    admin.rs         admin requeue swap test
```

Alternative: keep each scenario as its own `tests/e2e_<name>.rs`
integration target and change the recipe to run them by glob
(`cargo test --tests`), accepting that each binary boots its own
runtime and copy of the shared fixtures.

The `main.rs` form is preferred because it shares one tokio runtime
and one geckodriver session across the scenarios, which is what we
want for boot-cost reasons.

## Open questions

- Does the existing fixture DB at `tests/fixtures/sample.db` work for
  e2e or do we need a smaller curated one? (64 books is a lot to load
  through a real browser per test.)
- Do we wait for the upstream HTMX version we ship to provide a stable
  hook for "swap complete", or do we poll for the swapped DOM marker?
  fantoccini's `wait_for_find` covers the polling case but introduces
  one more tunable timeout per test.
- Should the admin requeue test run against the real RW handle (and
  reset the DB between tests) or use a per-test temp copy? Temp copy
  is simpler and matches the existing handler test pattern.
