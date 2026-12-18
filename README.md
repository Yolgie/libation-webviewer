# libation-webviewer

Browse, search and download your [Libation](https://github.com/rmcrackan/Libation)
audiobooks from a browser on your own private network.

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

**Requeue is experimental and off by default.** Its only intended change
to Libation data is setting the selected book's `UserDefinedItem.BookStatus`
to `0`. Libation must run a subsequent scan to process the request.
Keep writes disabled on your primary library while we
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
- Optional experimental requeue for a future Libation scan
- Graceful degradation when metadata, cover, or files are missing
- Multi-arch image (amd64 + arm64) signed with `cosign`, shipped with a CycloneDX SBOM

## Configuration

| Variable               | Default          | Purpose                                                                                        |
| ---------------------- | ---------------- | ---------------------------------------------------------------------------------------------- |
| `LIBATION_DB`          | _required_       | Path to `LibationContext.db` inside the container                                              |
| `LIBATION_BOOKS`       | _required_       | Path to the books folder inside the container                                                  |
| `CACHE_DIR`            | `/cache`         | Writable dir for the cover/thumb cache                                                         |
| `LISTEN_ADDR`          | `0.0.0.0:8080`   | Bind address                                                                                   |
| `ENABLE_ADMIN`         | `false`          | Mount the admin routes                                                                         |
| `ADMIN_PASSWORD`       | _unset_          | Plain-text password. Empty + `ENABLE_ADMIN=true` = anonymous admin (only on a trusted network) |
| `SESSION_SECRET`       | _unset_          | 64-char hex (32 bytes) anchoring the HMAC that signs session cookies. Unset = a key is generated at startup and sessions drop on restart |
| `LIBATION_DB_RW`       | _unset_          | Writable path to the same SQLite file. When unset, requeue returns HTTP 503 after authorization. |
| `ALLOW_UNKNOWN_SCHEMA` | _unset_          | When set to `1`/`true`, allow admin writes even when the EF Core migration head isn't in the known-good list shipped in the binary. Logged at WARN with the actual head |
| `RUST_LOG`             | `info`           | Standard `tracing-subscriber` filter                                                           |

## Development

```sh
mise install        # provisions Rust + cargo dev tools (see mise.toml)
just bootstrap      # sqlite3, file, ffmpeg, musl-tools via apt
just ci             # full local CI check (fmt + clippy + tests + coverage + audit + deny)
just test           # tests only
just run            # local cargo run
just image          # multi-arch docker build
```

### SonarQube results

Open the [sonar workflow](https://github.com/Yolgie/libation-webviewer/actions/workflows/sonar.yaml)
and download **sonar-results** from a completed run. The JSON includes the
commit, quality gate, metrics, unresolved issues and security hotspots.
Use a `main` run for the whole project or a same-repository pull request
run for changes in that PR. To refresh the project report on demand, use
**Run workflow** on `main`. Artifacts expire after 14 days.

The export only includes publicly readable results. The scan token stays
in GitHub Actions. A failed quality gate still produces a report.

## Changelog

See [`CHANGELOG.md`](./CHANGELOG.md). The `Unreleased` section is updated
in the same commit as each change.

## Licence

MIT. See [`LICENSE`](./LICENSE).
