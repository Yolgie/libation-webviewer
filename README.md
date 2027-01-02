# libation-webviewer

Browse, search and download your [Libation](https://github.com/rmcrackan/Libation)
audiobooks from a browser on your own private network. If a file is missing
or damaged, [sign in as an admin and requeue the book](#admin-requeue)
for Libation's next scan.

> **Our first goal is to treat your library as irreplaceable.**
> Start with read-only mounts for your database and books. Give the viewer
> a separate, disposable cache. Keep a backup you have tested restoring
> before considering any write access.

**Keep the viewer private.** Anyone who can reach it can browse and download
your books. The admin password protects admin actions only. Use localhost,
a trusted LAN or a private VPN. Do not expose the viewer to the public internet.

## Status

Pre-1.0. Browsing, filters, cover art, live file discovery and downloads
work with admin disabled. See the [roadmap](./ROADMAP.md) for release
criteria and the [audit](./docs/audit-f526a4b.md) for known gaps.

**Admin requeue is a core workflow.** Writes are opt-in and currently
experimental. Use an isolated copy while we
[validate write safety](https://github.com/Yolgie/libation-webviewer/issues/48).

## Quick start (Docker)

This Linux example runs on the Docker host's loopback interface. Replace
the two source paths with existing absolute paths. Use a non-root account
that can read the database and books and write to the cache.

Use the directory containing the SQLite database and its journal files.
Prefer [Libation's separate database directory](https://getlibation.com/docs/installation/docker)
to mounting a whole config directory that may contain account credentials
or encryption keys. Adjust the database filename if yours differs.

**Shared library permissions.** The `--user` flag below sets your UID and
primary GID. Docker does not copy your host account's supplementary groups.
If access depends on a shared group, use `id -G` to list your numeric group
IDs and `ls -ldn` to check the database, books and their directories.
Add one `--group-add` per required GID before the image name. For example,
if the database needs group 2001 and the books need group 2002, insert
`--group-add 2001 --group-add 2002` on the `--user` line before the trailing
backslash. Use your actual IDs and grant only the groups needed to read
files and traverse directories.

```sh
mkdir -p "$PWD/cache"
docker run -d \
  -p 127.0.0.1:8080:8080 \
  --mount type=bind,src=/path/to/libation/db,dst=/data/db,readonly \
  --mount type=bind,src=/path/to/libation/books,dst=/data/books,readonly \
  --mount "type=bind,src=$PWD/cache,dst=/cache" \
  -e LIBATION_DB=/data/db/LibationContext.db \
  -e LIBATION_BOOKS=/data/books \
  -e CACHE_DIR=/cache \
  --user "$(id -u):$(id -g)" \
  ghcr.io/yolgie/libation-webviewer:latest
```

Open <http://127.0.0.1:8080> on the Docker host.

Review the mounts and ports before using the [Compose example](./compose/).
It currently publishes on all interfaces and adds a writable config mount
even with admin disabled ([#56](https://github.com/Yolgie/libation-webviewer/issues/56)).
The [Dockge example](./examples/dockge/) enables admin on a VPN.

## Admin requeue

Select a filename under **Files** to save an existing copy to your device.
Choose **Re-queue for download** to ask Libation to fetch a fresh copy
on the server. The viewer's only intended change to Libation data is setting
`UserDefinedItem.BookStatus` to `0` for the selected book.

### Try it on an isolated library

1. Restore a backup to a separate test environment. Point the viewer and
   the test Libation instance at that library. Keep the viewer's books
   mount read-only. Libation itself needs to write to its test books folder.
2. Keep the quick start's read-only database mount. Mount the **same test
   database directory** a second time at `/data/db-rw` with write access.
   The viewer needs permission to write SQLite journal files there. Set
   `LIBATION_DB_RW=/data/db-rw/LibationContext.db`, matching the filename
   in `LIBATION_DB`. Never point the two paths at different copies.
3. Set `ENABLE_ADMIN=true` and a nonempty `ADMIN_PASSWORD`. Leaving the
   password blank makes admin actions anonymous. Leave `ALLOW_UNKNOWN_SCHEMA`
   unset and use [private HTTPS](#deployment-topology) for login.
4. Choose **Admin login**, open the book, check its title and ASIN, then
   choose **Re-queue for download**. Look for the **Queued** message.
   If it is missing, check the viewer logs before retrying.
5. Run the next Libation scan or wait for the scheduled run. A queued
   request only records the status change. Check Libation's result and
   use **Refresh** under **Files** to verify the new file.

To return to read-only operation, disable admin, unset `LIBATION_DB_RW`,
remove the writable database mount and recreate the viewer container.
This stops future requests. It does not undo a status change already made.

### Troubleshoot requeue requests

| HTTP response | What to check |
| --- | --- |
| 404 Not Found | With admin disabled, the requeue route is absent. If admin is enabled, refresh the library and check that the book is still active in Libation. |
| 401 Unauthorized | The viewer requires a password. Sign in again and check that the browser sends the session cookie over HTTPS. |
| 409 Conflict | Refresh the library and reopen the book. Its ASIN may now identify a different book, or the page may predate a viewer upgrade. If the problem persists, check for duplicate records, mismatched mounts or unexpected triggers. No change was committed. |
| 500 Internal Server Error | A database operation or other internal step failed. Check the viewer logs before retrying. |
| 503 Service Unavailable | Check the schema warning and viewer logs for an unknown or missing migration. Verify the read mount, required columns and `LIBATION_DB_RW`. |

The form sends the book ID shown on the page along with the ASIN in the
URL. Direct clients must send that `book_id` as a URL-encoded form field.
A missing, invalid or mismatched ID returns 409. Reopen any book pages
left open across this viewer upgrade before requeuing.

### Requeue after a Libation upgrade

The library and book pages show the viewer version, the library's latest
migration ID and whether the viewer recognizes that schema for requeue.
The footer refreshes on each full page load. The migration history records
the Entity Framework version in `ProductVersion`. To find the installed
Libation release, check Libation itself.

A recognized schema alone does not grant write access. If requeue is
unavailable, the page explains why. If a request fails, look for a message
beside the button before retrying.

The viewer checks the read-only database at startup. Each requeue also
checks the current migration and book identity on the writable connection
inside the update transaction. An upgrade while the viewer is running can
therefore block requeue immediately. Browsing continues if the library
remains readable. The footer tells you which action to take.

- **Schema recognized now** means the startup check failed earlier.
  Restart the viewer container to run that check again.
- **Unrecognized for requeue** means the current viewer image does not
  recognize this migration. Pull a compatible viewer image and recreate
  the viewer container. Restarting the existing image keeps the same code.
- **Compatibility unknown** means the viewer could not read a migration
  ID. Check the database mount and migration history before restarting.

`ALLOW_UNKNOWN_SCHEMA=1` accepts an unrecognized migration ID at your own
risk. It cannot bypass unreadable or empty migration history, mismatched
files or book IDs, ambiguous ASINs, broken read queries, status-table triggers
or unexpected change counts. It applies to future unknown IDs too. Verify
compatibility on an isolated copy before enabling it.

### Readiness and safe restores

Set `LIBATION_DB` even if storage mounts late. If the file is missing or
the viewer cannot query it yet, the library and book pages explain the
outage. Those pages and `/healthz` return HTTP 503. Check the mount and
read permissions inside the container. The viewer retries read-only after
1, 2, 4, 8 and 16 seconds, then every 30 seconds. It never creates a
missing database or accepts requeue requests while waiting.

Once the first library passes the read checks, refresh the page. No
restart is needed for a late initial mount. The usual schema, mount and
admin checks still apply to requeue.

`/healthz` checks the library and book queries, including an empty library.
It returns 503 when required tables or columns are missing or the read
file has changed. It does not scan every row. An unfamiliar migration,
missing migration history or an invalid writable mount alone leaves a
readable library healthy. When a page fails, check the recovery instructions
and the server logs. A failed search keeps the current URL and offers Retry.

On Unix, the viewer verifies the database file and parent directory by
device and inode, plus the filename. Mount the whole directory twice so
SQLite sees the same journals. In WAL mode, keep the `-wal` and `-shm` files
accessible. The viewer briefly pauses database reads during requeue and
asks SQLite to keep those files when the writer closes. Separate copies and hard links in other
directories cannot be used for requeue. On platforms without these identity
checks, leave the viewer read-only. Keep unverified storage read-only.

**Stop Libation and the viewer before restoring.** Use a consistent,
verified SQLite backup. Verify both mounts before restarting. A detected
replacement or loss of the read file disables database requests until the
viewer restarts. A live file swap can still race with commit, and overwriting
the same file in place may be undetectable.

## Deployment topology

For access from other trusted devices, put a **private TLS-terminating
reverse proxy** in front of the viewer. Restrict the proxy to trusted
clients and keep the viewer port off public interfaces. TLS encrypts
traffic but does not restrict who can connect. The Caddy example assumes
a shared Docker network and a private hostname.

```
browser  ──HTTPS──▶  Caddy (LE certs)  ──HTTP──▶  libation-webviewer
```

A minimal `Caddyfile` looks like:

```caddyfile
library.example.org {
    reverse_proxy libation-webviewer:8080
    # Optional but recommended: bound login brute-force attempts.
    # (Requires the caddy-ratelimit module.)
    rate_limit {
        zone admin_login {
            key {remote_host}
            events 10
            window 1m
        }
        match {
            path /admin/login
            method POST
        }
    }
}
```

Two consequences for the viewer:

- **Session cookies are issued with `Secure`** (i.e. browsers will only
  send them back over HTTPS). Serving the viewer over plain HTTP will
  silently drop the cookie and break the admin flow.
- **Login rate-limiting is delegated to the reverse proxy** by design.
  The viewer doesn't ship an in-app rate limiter, on the assumption
  that the deployer has Caddy (or nginx, Traefik, etc.) doing the
  edge-level work. Keep the network private even with rate limiting.

For long-lived sessions across container restarts, set
`SESSION_SECRET` (see [Configuration](#configuration)). Without it
the HMAC key is generated at startup and sessions drop on restart —
the same effective behaviour as the original in-memory session map.

## Features

- Read-only browse list with sort/filter, cover art, detail pages, download links
- `.m4b` and `.mp3` first-class (embedded `covr` / `APIC` cover atoms)
- [Admin requeue](#admin-requeue) for an individual book on the next Libation scan
- Graceful degradation when metadata, cover, or files are missing
- Multi-arch image (amd64 + arm64) signed with `cosign`, shipped with a CycloneDX SBOM

## Configuration

| Variable               | Default          | Purpose                                                                                        |
| ---------------------- | ---------------- | ---------------------------------------------------------------------------------------------- |
| `LIBATION_DB`          | _required_       | Path to `LibationContext.db` inside the container                                              |
| `LIBATION_BOOKS`       | _required_       | Path to the books folder inside the container                                                  |
| `CACHE_DIR`            | `/cache`         | Writable dir for the cover/thumb cache                                                         |
| `LISTEN_ADDR`          | `0.0.0.0:8080`   | Bind address                                                                                   |
| `ENABLE_ADMIN`         | `false`          | Mount the admin routes. When disabled, login, logout and requeue return HTTP 404. |
| `ADMIN_PASSWORD`       | _unset_          | Plain-text password. Empty + `ENABLE_ADMIN=true` = anonymous admin (only on a trusted network) |
| `SESSION_SECRET`       | _unset_          | 64-char hex (32 bytes) anchoring the HMAC that signs session cookies. Unset = a key is generated at startup and sessions drop on restart |
| `LIBATION_DB_RW`       | _unset_          | Writable path to the same SQLite file. With admin enabled, authorized requeue requests return HTTP 503 if this path is unset. |
| `ALLOW_UNKNOWN_SCHEMA` | _unset_          | Set to `1` or `true` to accept an unrecognized migration ID. See [upgrade guidance](#requeue-after-a-libation-upgrade) for limits. |
| `RUST_LOG`             | `info`           | Standard `tracing-subscriber` filter                                                           |

## Development

```sh
mise install        # provisions Rust + cargo dev tools (see mise.toml)
just bootstrap      # sqlite3, file, ffmpeg, musl-tools via apt
just ci             # Rust CI checks (fmt + clippy + tests + coverage + audit + deny)
just test           # Rust tests only
just e2e-setup      # install Playwright in a dedicated Python environment
just e2e            # run headless browser tests against the compiled viewer
just run            # local cargo run
just image          # multi-arch docker build
```

The [browser suite](docs/e2e-tests-plan.md) uses Python 3.11+ with
`venv` and Chrome or Chromium on Linux. It starts its own loopback viewer
and uses temporary fixtures. No running Libation instance is required.

### Choosing HTMX swap targets

Render elements that change together in one Askama template and swap them
as a unit. For example, a filtered list, its count and its empty state
describe the same query. Include the same template on the initial page
and return it from the HTMX endpoint so a refresh shows the same result.

Keep controls such as the search box outside the swap target to preserve
focus while typing. With `outerHTML`, return the target's ID on the new
root element so the next request can find it. Reserve out-of-band swaps
for independent parts of the page, such as a global notification.

### SonarQube results

Open the [sonar workflow](https://github.com/Yolgie/libation-webviewer/actions/workflows/sonar.yaml)
and download **sonar-results** from a completed run. The JSON includes the
commit, quality gate, metrics, unresolved issues and security hotspots.
Use a `main` run for the whole project or a same-repository pull request
run for changes in that PR. To refresh the project report on demand, use
**Run workflow** on `main`. Artifacts expire after 14 days.

CI shares its **lcov** artifact with SonarQube. The JSON reports SonarQube's
`coverage` on `main` and `new_coverage` on PRs with executable changes.

The export only includes publicly readable results. The scan token stays
in GitHub Actions. A failed quality gate still produces a report.

## Changelog

See [`CHANGELOG.md`](./CHANGELOG.md). The `Unreleased` section is updated
in the same commit as each change.

## Licence

MIT. See [`LICENSE`](./LICENSE).
