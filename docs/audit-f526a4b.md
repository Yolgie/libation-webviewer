# Audit baseline for f526a4b

This record preserves the evidence behind the [roadmap](../ROADMAP.md).
It describes [the audited revision](https://github.com/Yolgie/libation-webviewer/tree/f526a4b355b1ff970ee5fde297fe778b78f06ed4).
See [the release tracker](https://github.com/Yolgie/libation-webviewer/issues/17)
for follow-up work. Recheck findings against the current revision before
making a release decision.

## What was measured

The review used Linux, Rust 1.100.1, the committed lockfile, temporary
copies of the 64-book fixture and headless Chromium on loopback. It
included source and workflow review. It did not run hosted release jobs,
publish images or connect to a real Libation installation.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
cargo nextest run --locked --all
cargo llvm-cov nextest --locked --lcov --output-path target/audit-lcov.info
cargo llvm-cov report --summary-only
cargo audit
cargo deny check
```

All **119 tests passed** with none skipped, including 42 unit and 77
integration tests. Formatting, Clippy and the build passed. Cargo warned
about unused dependencies. The advisory scan reported no known vulnerable
dependencies at review time. Dependency policy checks passed with warnings
for duplicate versions and unused license allowances.

LLVM reported **1,247 of 1,507 lines (82.75%)**, 85.02% of functions and
78.97% of regions. The summary includes inline Rust tests. A separate count
of explicit LCOV line records outside the four inline test modules and
the test-only auth helper gave **891 of 1,133 lines (78.6%)**. These
methods count lines differently. Neither measures browser behavior.
Branch coverage was not measured.

| Rust module | LLVM line coverage | Significance |
| --- | ---: | --- |
| Auth | 100% | Modified, malformed and expired cookies are tested. |
| HTML and query | 98.63% and 98.25% | Tests cover text cleanup, filters and URL construction. |
| Database and filesystem | 91.04% and 89.02% | The suite uses real SQLite and file fixtures. |
| Cover pipeline | 85.48% | MP3 and M4B samples exercise extraction and resizing. |
| Health and admin routes | 80.00% and 79.53% | Handler tests supply the schema decision directly. |
| Library and book routes | 75.47% and 75.36% | The suite checked image links without calling the image handlers. |
| Error handling | 57.14% | Error conversion paths have limited coverage. |
| Startup | 0% | The Rust suite bypassed the binary's startup configuration. |

## Why the first priority is write isolation

The viewer normally reads through a read-only pool. Requeue opens a
separate writable connection. This keeps the intended write small, but
checking a schema at startup cannot establish what a later transaction
will see.

**Observed behavior.** With the override disabled, the viewer started on
a known database. Adding a newer migration to that temporary database
after startup still allowed a requeue. The response was HTTP 200 and
the book's status changed from 1 to 0. Verify the migration and selected
book on the actual write transaction. Test mismatched mounts as a separate
case, since numeric IDs can identify different books in two databases.

**Experiment on a disposable source copy.** The original SQL targets
one book. Deliberately broadening its predicate to update all 64 books
still passed all 119 tests. The assertions inspected the target row
without comparing the remaining library.

A trial regression test captured ordered pairs of book identifier and
status before the request, changed only the intended status in the
expected snapshot and compared it with all rows after the request.
It failed against the altered query. With the original query restored,
all 120 tests in that trial passed. The trial was separate from the
committed suite. [#48](https://github.com/Yolgie/libation-webviewer/issues/48) and [#49](https://github.com/Yolgie/libation-webviewer/issues/49) track the fix and regression.

## Other observed behavior

| Check | Result at the audited revision | Follow-up |
| --- | --- | --- |
| Start with a missing database and writable cache | Pool setup timed out after about 30 seconds. The process exited before serving the documented fallback. | [#50](https://github.com/Yolgie/libation-webviewer/issues/50) |
| Open an empty SQLite file | The library reported a missing table while `/healthz` returned 200. Its `SELECT 1` does not require library tables. | [#51](https://github.com/Yolgie/libation-webviewer/issues/51) |
| Open a book as admin with no writable path | The button appeared. Clicking returned 503 and left the HTMX status area blank. | [#52](https://github.com/Yolgie/libation-webviewer/issues/52) |
| Type “Hail Mary” in Chromium | One result and a new URL appeared. The heading stayed at 64 books until reload, then showed “1 books”. | [#53](https://github.com/Yolgie/libation-webviewer/issues/53) |

## What code review found

- The release job moved tags before scanning and signing. A subsequent
  failure could leave a published tag unverified. No failed publication
  was observed. See [#54](https://github.com/Yolgie/libation-webviewer/issues/54).
- The manifest advertised Rust 1.80 while locked `rusqlite 0.43.0`
  declared 1.89.0. Cargo flagged `time` and `tower-http`. Fixture recipes
  printed TODOs. See [#55](https://github.com/Yolgie/libation-webviewer/issues/55), [#62](https://github.com/Yolgie/libation-webviewer/issues/62) and [#63](https://github.com/Yolgie/libation-webviewer/issues/63).
- Generic Compose hardcoded admin off while mounting a second writable
  config directory. Review least privilege and file eligibility across
  media routes. See [#56](https://github.com/Yolgie/libation-webviewer/issues/56), [#57](https://github.com/Yolgie/libation-webviewer/issues/57) and [#65](https://github.com/Yolgie/libation-webviewer/issues/65).
- Synchronous directory scans run even before cached thumbnail reads.
  Image resizing also runs on async workers. Measure before claiming an
  impact on large libraries. See [#58](https://github.com/Yolgie/libation-webviewer/issues/58).
- Container smoke checks cover startup, detail and download, but their
  pull request path filter skipped source-only changes. Add direct image
  and browser checks alongside the existing suite. See [#59](https://github.com/Yolgie/libation-webviewer/issues/59),
  [#60](https://github.com/Yolgie/libation-webviewer/issues/60), [#61](https://github.com/Yolgie/libation-webviewer/issues/61) and [#66](https://github.com/Yolgie/libation-webviewer/issues/66).

The [browser plan](./e2e-tests-plan.md) and [tracing notes](./tracing-plan.md)
preserve earlier design options. The release decision also needs evidence
from real private installations, including backup restoration, storage
compatibility and a completed scan.
