# Working on libation-webviewer

## Start with the ticket

- Read the acceptance criteria, [roadmap](ROADMAP.md) and related open issues and PRs. Identify
  overlap before expanding scope. Record which criteria the change covers and leave
  unverified work open.
- Reproduce a bug on disposable data and write a failing regression test first.
  Check that it fails for the intended reason. Keep the fix, its tests and any
  operator-facing changes together.
- Think through what can change between startup, page load, submission and commit.
  Exercise an upgrade, a stale page or a lost mount while the viewer is running when
  relevant.

## Protect the library

Use temporary copies of [sample.db](tests/fixtures/sample.db) for write tests.
Never run destructive checks against a user's library or the tracked fixture.
Keep account data, keys, private paths and raw SQLite errors out of UI responses
and published diagnostics.

- Keep browsing read-only and writes opt-in. Readiness measures whether the viewer
  can query a library, including an empty one. A missing writer or unfamiliar
  migration alone must not break browsing. Never open a writer to render a page or
  check health.
- For requeue, enforce admin configuration and authentication. Verify the original
  database and journal location. The submitted book ID must still match one active
  book with that ASIN on both connections. Under `BEGIN IMMEDIATE`, recheck identity, schema,
  required queries and target. Verify identity again before commit. Roll back on
  ambiguity, unexpected triggers or extra changes. Only the selected `UserDefinedItem.BookStatus` may
  change to zero.
- A matching filename, ASIN or numeric ID cannot distinguish copies. Check file and
  directory identity and the filename. A detected replacement invalidates the open
  pool until restart. Keep initial startup recovery separate from adopting a
  replacement. Stop both applications before restoring a consistent backup.
- A migration ID identifies a schema. `__EFMigrationsHistory.ProductVersion` identifies Entity Framework. Verify the
  Libation release independently. Record version, migration, storage, journal mode
  and read/write results before extending the allowlist. An override cannot waive
  identity, history or write checks. See [#67](https://github.com/Yolgie/libation-webviewer/issues/67) and [#95](https://github.com/Yolgie/libation-webviewer/issues/95).

## Verify the change

For database and route changes, use the [project toolchain](mise.toml) and run

```sh
cargo test --locked --lib db::tests
cargo test --locked --test admin --test db_queries --test handlers
```

- Run [`just ci`](justfile) before submitting code changes. Inspect coverage on
  changed production lines and distinguish inline test code from runtime behavior.
- For HTMX changes, run `just e2e-setup` once and `just e2e` to exercise the compiled
  viewer on loopback with isolated fixtures and fresh browser contexts. Check the
  visible result, keyboard access and underlying state after success and failure.
  See the [browser guide](docs/e2e-tests-plan.md).
- For container changes, run `bash .github/scripts/smoke-image.sh IMAGE ARCH` with a locally loaded image and its Docker
  architecture, such as `amd64`. This checks read-only operation. Test writes
  separately as a non-root user with the same disposable directory mounted read-only
  and read-write. Also verify rejection of a separate copy.
- In WAL mode, SQLite can reuse a read-only shared-memory mapping across connections
  in one process. Drain readers before opening the writer, keep the original
  identity pinned and preserve the sidecar files needed by subsequent readers. Check
  browsing and health after requeue both with an external WAL client connected and
  after it disconnects.
- A successful requeue confirms the status update. [Verify the subsequent Libation download separately](https://github.com/Yolgie/libation-webviewer/issues/70) before claiming support for a
  deployment.

### Prove write isolation

On a disposable checkout containing [#91](https://github.com/Yolgie/libation-webviewer/pull/91), run the following test against its temporary fixture.

```sh
cargo test --locked --test admin requeue_only_touches_book_status_column -- --exact
```

1. Confirm the test passes and compares every column of every status row with the
   expected snapshot.
2. In that checkout only, change the requeue UPDATE in `src/db.rs` from `WHERE BookId = ?1` to `WHERE ?1 IS NOT NULL`.
   This keeps the parameter bound while matching every book. Run the same command
   and confirm it fails because the viewer rejects the broad update.
3. To verify the snapshot independently, bypass both change-count checks only in the
   disposable checkout and confirm the test fails on the extra rows. Discard the
   experimental changes. Rerun the original test and confirm it passes. Never commit
   either mutation.

## Finish the ticket

- Review the final diff against the criteria. Check failure paths, stale state,
  rollback and user recovery. Update the [README](README.md), [design notes](PLAN.md) and [changelog](CHANGELOG.md) when behavior
  changes.
- Prefer one Conventional Commit per cohesive change, such as `fix(admin): reject stale requeue requests`. Preserve other
  contributors' work. When rewriting a published branch is authorized, check the
  remote tip and use `--force-with-lease` with the expected SHA.
- Follow the [PR template](.github/pull_request_template.md). Report what ran, what failed before the fix and what remains
  unverified. Distinguish manual checks from committed automation. Link evidence to
  overlapping tickets and call out unfinished criteria.
- Verify CI, SonarQube and CodeQL on the final pushed commit, including after a
  squash or rebase. Inspect the quality gate, findings and review threads as well as
  workflow status.
