# Roadmap to 1.0

**Treat user data as irreplaceable.** The viewer has two core workflows.

- **Browse and download.** Find a book and save its existing files to a
  device with read-only access to the library.
- **Admin requeue.** From the same book page, an authorized operator can
  [request a fresh download](./README.md#admin-requeue) for the next
  Libation scan without opening a desktop session on the server.

Read-only installation is the default. Operators who opt into writes
need confidence that only the selected book changes. Both groups should
be able to upgrade, roll back or remove the viewer and keep using Libation.

[Release checklist](https://github.com/Yolgie/libation-webviewer/issues/17) · [Audit evidence](./docs/audit-f526a4b.md) · [Installation](./README.md#quick-start-docker) · [Original design](./PLAN.md)

## Who we are building for

The first supported setup is a private installation on localhost, a trusted
LAN or a private VPN. The project and its releases are public. The operator
chooses who can reach the service, and everyone with access can read and
download the library. A household guest network may already be too broad.
Keep the viewer off public interfaces, including through a reverse proxy.

This scope fits a viewer that reads local files. It is a design choice.
[Libation supports desktop platforms](https://github.com/rmcrackan/Libation)
and its [Docker guide](https://getlibation.com/docs/installation/docker)
describes an as-is image that runs once by default. These sources give no
deployment shares. The beta will test our assumptions with real operators.
A requeue still needs a subsequent Libation invocation.

Direct internet hosting, public sharing, multi-user accounts, streaming and
playback synchronization are outside 1.0. Reconsider public ingress only
after a separate threat model addresses read and download authorization,
session revocation, request forgery, rate limits, resource limits and
independent security review.

## How we protect a library

1. **Minimize access.** Prefer a dedicated database directory with its
   SQLite sidecars and a separate books directory, both mounted read-only.
   Keep account settings and master keys out of the viewer. Only the
   disposable cache needs persistent write access for browsing.
2. **Make changes deliberate.** Keep admin disabled by default. The only
   intended edit is to reset one selected book's `UserDefinedItem.BookStatus`
   to `0`. Verify the writable database, schema and book identity at the
   point of change. Refuse ambiguous writes and report the outcome.
3. **Prove recovery.** Rehearse on isolated copies, including a real restore
   and a Libation scan. A container rollback cannot restore a database.
   Never use someone's only library to test a failure.
4. **Protect privacy during support.** Use synthetic fixtures and redacted
   reports. Keep account files, keys, personal libraries and raw logs out
   of public issues. Follow the [security policy](./.github/SECURITY.md)
   for private reports.

These are release criteria. The [audit](./docs/audit-f526a4b.md) records
where the implementation still falls short.

## Delivery plan

Phase numbers are proposed checkpoints. GitHub issues hold acceptance
criteria and current status. Add evidence to the linked issue as work lands
and update [the 1.0 checklist](https://github.com/Yolgie/libation-webviewer/issues/17) when a decision changes.

### 0.2 · Make failures safe

| Work | Tickets |
| --- | --- |
| Check the writable database inside the transaction and prove every other book stays unchanged | [Write guard](https://github.com/Yolgie/libation-webviewer/issues/48) · [Regression test](https://github.com/Yolgie/libation-webviewer/issues/49) |
| Serve a useful fallback while storage is unavailable and check library readiness | [Startup](https://github.com/Yolgie/libation-webviewer/issues/50) · [Health probe](https://github.com/Yolgie/libation-webviewer/issues/51) |
| Surface requeue failures and keep counts correct after filtering | [Admin feedback](https://github.com/Yolgie/libation-webviewer/issues/52) · [Filtered count](https://github.com/Yolgie/libation-webviewer/issues/53) |
| Limit mounts, ports and file access to what the viewer needs | [Compose](https://github.com/Yolgie/libation-webviewer/issues/56) · [Private installation](https://github.com/Yolgie/libation-webviewer/issues/65) · [Media selection](https://github.com/Yolgie/libation-webviewer/issues/57) |
| Exercise real endpoints, the compiled image and browser interactions | [Artwork](https://github.com/Yolgie/libation-webviewer/issues/59) · [Container checks](https://github.com/Yolgie/libation-webviewer/issues/60) · [HTMX](https://github.com/Yolgie/libation-webviewer/issues/61) |
| Make the build and test setup reproducible | [Rust minimum](https://github.com/Yolgie/libation-webviewer/issues/55) · [Dependencies](https://github.com/Yolgie/libation-webviewer/issues/62) · [Fixtures](https://github.com/Yolgie/libation-webviewer/issues/63) · [Coverage](https://github.com/Yolgie/libation-webviewer/issues/66) |
| Publish a discoverable project website and improve repository metadata | [GitHub Pages](https://github.com/Yolgie/libation-webviewer/issues/83) · [Search discoverability](https://github.com/Yolgie/libation-webviewer/issues/84) |
| Verify release artifacts before tags move | [Image promotion](https://github.com/Yolgie/libation-webviewer/issues/54) |

**Exit check.** Demonstrate a private read-only install, recovery from
missing storage, a successful authenticated requeue on a test copy and
the rejected write cases. A deliberately broadened test query
must fail the regression suite. Record critical test results separately
from the proposed 85% production line coverage target.

### 0.3 · Prove compatibility and recovery

- [Publish the tested version and storage matrix](https://github.com/Yolgie/libation-webviewer/issues/67). Record exact
  migration heads, permissions, journal modes and storage arrangements.
  Check at least two Libation releases. Treat a network audio share and a
  live SQLite database on network storage as distinct cases.
- [Limit each schema override to one approved migration ID](https://github.com/Yolgie/libation-webviewer/issues/95).
  If Libation advances to another unrecognized migration, block requeue
  even from an open book page. Keep browsing available while the library
  remains readable.
- [Test real-world library layouts](https://github.com/Yolgie/libation-webviewer/issues/68) with synthetic data covering
  multiple accounts, ambiguous identifiers, localized names, split files
  and custom folder templates.
- [Restore a consistent backup](https://github.com/Yolgie/libation-webviewer/issues/69) before [rehearsing requeue and concurrent scans](https://github.com/Yolgie/libation-webviewer/issues/70).
  Separate the viewer's change from Libation's later work.
- [Record administrative outcomes safely](https://github.com/Yolgie/libation-webviewer/issues/71) and verify that support
  diagnostics omit sensitive information.

**Exit check.** Publish separate read and write verdicts per tested setup.
Keep writes experimental wherever a restore, identity check or real scan
remains unverified. Keep unknown combinations read-only.

- [Contact Libation maintainers about companion-tool discovery](https://github.com/Yolgie/libation-webviewer/issues/85) once safety and compatibility evidence is available; continue outreach during 0.4 if needed.

### 0.4 · Make the library usable on everyday devices

- [Measure blocking work and concurrency](https://github.com/Yolgie/libation-webviewer/issues/58) before choosing how to
  [bound rendering and preserve navigation](https://github.com/Yolgie/libation-webviewer/issues/73). Start with 1,000 books,
  explore 10,000 and record cold and warm cache results.
- [Follow the system theme](https://github.com/Yolgie/libation-webviewer/issues/18) and [test accessible workflows](https://github.com/Yolgie/libation-webviewer/issues/72).
  Include keyboard use, mobile layouts, status announcements and an
  explicit requeue confirmation.

**Exit check.** Search, inspect, download and return to the same results
on a phone and with a keyboard. Publish performance limits and cache
behavior with the test conditions.

### 0.5 · Run a private-installation beta

- [Time the read-only installation guide](https://github.com/Yolgie/libation-webviewer/issues/74). Aim for ten minutes with
  Docker and Libation already working. Include a Compose example, a sample
  environment file, screenshots, permissions and troubleshooting.
- [Validate NAS recipes](https://github.com/Yolgie/libation-webviewer/issues/75) for Unraid, Synology and TrueNAS. Label
  unverified setups clearly.
- [Publish support and contribution guidance](https://github.com/Yolgie/libation-webviewer/issues/76). Explain maintenance,
  distribution rights, safe reports and the project's independence.
- [Invite independent testers](https://github.com/Yolgie/libation-webviewer/issues/77) to install a beta in their own private
  environments. Start read-only and collect voluntary, redacted results.
  Invite admins to test requeue separately on isolated, recoverable copies.
  Follow the request through the next scan and verify the resulting file.

- [Recruit beta testers through audiobook and self-hosting communities](https://github.com/Yolgie/libation-webviewer/issues/86) and seek AudiobookHub inclusion, following current community rules and keeping installations private.

**Exit check.** Aim for at least five independent, unaided installs over
several weeks. Record where people needed help, retest fixes and stop the
trial if there is data loss, unintended access or a wrong-book download.

### 1.0 RC · Rehearse release and rollback

- [Pin and verify the release candidate](https://github.com/Yolgie/libation-webviewer/issues/78) on amd64 and arm64. Explain
  tag policies, prereleases, support windows and how to verify signatures
  and the software bill of materials.
- [Rehearse upgrade, interruption, rollback and removal](https://github.com/Yolgie/libation-webviewer/issues/79) with writes
  disabled. Verify Libation and representative media after each step.
  On an isolated, compatible setup, re-enable admin after the upgrade,
  repeat the single-book requeue and verify the return to read-only mode.

**Exit check.** A new operator can identify and verify a release, return
to a known good viewer image and distinguish that procedure from restoring
a library. Link the results from the candidate notes.

### 1.0 · Decide what to support and publish

Use [the release checklist](https://github.com/Yolgie/libation-webviewer/issues/17) to record evidence, unresolved limitations
and the final decision. Resolve serious data integrity, access and reliability
defects before release. Aim to support both browsing and admin requeue
on verified configurations. Document which versions passed the single-book
write, concurrent scan and restore checks. Keep admin opt-in and identify
any remaining write limitations explicitly.
Publish matching images, GitHub release notes, changelog, compatibility
matrix and recovery instructions. Verify the published digest with a fresh
installation.

After release verification, [publish the 1.0 launch announcement and request an upstream documentation link](https://github.com/Yolgie/libation-webviewer/issues/87).

### Post-1.0 · Expand discovery when eligible

- [Submit to eligible self-hosting directories and NAS catalogs](https://github.com/Yolgie/libation-webviewer/issues/88). Verify current eligibility and submission rules; this is not a 1.0 release blocker.
