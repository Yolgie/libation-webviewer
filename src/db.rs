//! rusqlite queries against Libation's SQLite DB.
//!
//! Read paths run through `LibraryPool` — an r2d2 pool of read-only
//! connections — and execute under `tokio::task::spawn_blocking` so
//! rusqlite's synchronous calls never stall an async runtime thread.
//! The single write path (the admin requeue) opens a separate RW
//! connection on demand. One transaction verifies the current migration
//! and the ASIN/BookId pair before updating exactly one row. The list
//! query (`LIST_BOOKS_SQL`) assembles the library view in one pass;
//! per-book detail (`get_book_by_asin`) loads contributors, series,
//! and supplements around the core row.

mod identity;
pub use identity::IdentityError;
use identity::LibraryIdentity;

use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior};

use crate::compatibility::{Issue, Schema};
use crate::html::decode_entities;
use crate::view::{BookDetail, BookView, SeriesEntry};

/// Migration ids the viewer has been validated against. Add new heads
/// here whenever Libation ships a schema migration the viewer has been
/// re-tested against. `ALLOW_UNKNOWN_SCHEMA=1` lets an operator override
/// the resulting gate at runtime.
const KNOWN_GOOD_MIGRATIONS: &[&str] = &[
    // Latest seen as of June 2026, from the sample DB.
    "20260427201829_ReAddCategoryName2",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaStatus {
    Known,
    Unknown,
}

#[derive(thiserror::Error, Debug)]
pub enum RequeueError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("requeue refused: {0:?}, migration {1:?}")]
    Refused(Issue, Option<String>),
    #[error("book is no longer in the library")]
    TargetMissing,
    #[error("ASIN does not uniquely identify the expected book")]
    TargetMismatch,
    #[error("expected one status row, updated {0}")]
    RowCount(usize),
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
}

/// Unified error for the DB layer — covers pool-acquisition failures,
/// rusqlite errors, and blocking-task panics. Slice 4c (`AppError`)
/// will convert this into an HTTP response.
#[derive(thiserror::Error, Debug)]
pub enum DbError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("cannot inspect library file: {0}")]
    File(#[from] std::io::Error),
    #[error("connection pool error: {0}")]
    Pool(#[from] r2d2::Error),
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
    #[error("db worker task failed: {0}")]
    Join(String),
}

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const LIST_BOOKS_SQL: &str = r#"
SELECT
  b.BookId,
  b.AudibleProductId,
  b.Title,
  b.Subtitle,
  b.LengthInMinutes,
  b.Locale,
  b.Language,
  b.DatePublished,
  COALESCE(udi.BookStatus, 0),
  COALESCE(udi.IsFinished, 0),
  lb.DateAdded,
  COALESCE(lb.IsAudiblePlus, 0),
  COALESCE(lb.AbsentFromLastScan, 0),
  (SELECT GROUP_CONCAT(c.Name, '|||')
     FROM BookContributor bc
     JOIN Contributors c ON bc.ContributorId = c.ContributorId
     WHERE bc.BookId = b.BookId AND bc.Role = 1),
  (SELECT GROUP_CONCAT(c.Name, '|||')
     FROM BookContributor bc
     JOIN Contributors c ON bc.ContributorId = c.ContributorId
     WHERE bc.BookId = b.BookId AND bc.Role = 2)
FROM Books b
LEFT JOIN LibraryBooks lb ON b.BookId = lb.BookId
LEFT JOIN UserDefinedItem udi ON b.BookId = udi.BookId
WHERE COALESCE(lb.IsDeleted, 0) = 0
ORDER BY b.Title COLLATE NOCASE
"#;

const GET_BOOK_SQL: &str = r#"
SELECT
  b.BookId,
  b.AudibleProductId,
  b.Title,
  b.Subtitle,
  b.LengthInMinutes,
  b.Locale,
  b.Language,
  b.DatePublished,
  b.Description,
  b.PictureLarge,
  COALESCE(udi.BookStatus, 0),
  COALESCE(udi.IsFinished, 0),
  lb.DateAdded,
  COALESCE(lb.IsAudiblePlus, 0),
  COALESCE(lb.AbsentFromLastScan, 0)
FROM Books b
LEFT JOIN LibraryBooks lb ON b.BookId = lb.BookId
LEFT JOIN UserDefinedItem udi ON b.BookId = udi.BookId
WHERE b.AudibleProductId = ?1
  AND COALESCE(lb.IsDeleted, 0) = 0
"#;

const CONTRIBUTORS_SQL: &str = r#"
SELECT bc.Role, c.Name
FROM BookContributor bc
JOIN Contributors c ON bc.ContributorId = c.ContributorId
WHERE bc.BookId = ?1
ORDER BY bc.Role, bc."Order"
"#;

const SERIES_SQL: &str = r#"
SELECT s.Name, sb."Order"
FROM SeriesBook sb
JOIN Series s ON s.SeriesId = sb.SeriesId
WHERE sb.BookId = ?1
ORDER BY sb."Order"
"#;

const SUPPLEMENTS_SQL: &str = r#"
SELECT Url FROM Supplement WHERE BookId = ?1 ORDER BY SupplementId
"#;

/// Pool of read-only SQLite connections. Clone-cheap (the pool itself
/// is wrapped in an `Arc` by r2d2). Each `ro` call grabs a pooled
/// connection and runs the closure inside `spawn_blocking` so the
/// synchronous rusqlite work never blocks the tokio runtime.
#[derive(Debug, Clone)]
pub struct LibraryPool {
    inner: Arc<PoolInner>,
}

#[derive(Debug)]
struct PoolInner {
    ro: RwLock<r2d2::Pool<SqliteConnectionManager>>,
    identity: LibraryIdentity,
}

impl LibraryPool {
    /// Pass a literal filesystem path. A URI would interpret ?, # and %
    /// in filenames and could open a different database.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = std::path::absolute(path)?;
        let identity = LibraryIdentity::capture(path.clone())?;
        let ro = Self::readers(&path);
        identity.verify_read(Some(&*ro.get()?))?;
        Ok(Self {
            inner: Arc::new(PoolInner {
                ro: RwLock::new(ro),
                identity,
            }),
        })
    }

    fn readers(path: &Path) -> r2d2::Pool<SqliteConnectionManager> {
        let manager = SqliteConnectionManager::file(path)
            .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_init(|c| c.busy_timeout(BUSY_TIMEOUT));
        // Open lazily so refreshing the pool cannot open a reader while
        // the writer holds the exclusive guard.
        r2d2::Pool::builder()
            .max_size(4)
            .min_idle(Some(0))
            // The pool's SELECT 1 can repeatedly discard handles on a
            // broken mount. ro() checks identity and reports query errors.
            .test_on_check_out(false)
            .build_unchecked(manager)
    }

    pub fn db_path(&self) -> &Path {
        self.inner.identity.path()
    }

    /// Use the same read snapshot for the initial mount and /healthz.
    pub async fn check_readiness(&self) -> Result<(), DbError> {
        self.ro(|conn| {
            let tx = conn.unchecked_transaction()?;
            ping(&tx)
        })
        .await
    }

    /// Metadata only. Rendering a page must never open the writable file.
    pub(crate) fn check_mount(&self, path: &Path) -> Result<(), IdentityError> {
        self.inner.identity.verify_write(path, None)
    }

    /// The write path is always anchored to this pool's original library.
    /// Call on the blocking worker after resolving the ASIN on the pool.
    pub(crate) fn requeue_book(
        &self,
        path: &Path,
        asin: &str,
        expected_id: i64,
        allow_unknown_schema: bool,
    ) -> Result<(), RequeueError> {
        let identity = &self.inner.identity;
        // SQLite on Unix shares one WAL index mapping per inode in this
        // process. A mapping opened through the read-only mount prevents
        // a writer on the second mount from acquiring a writable index.
        // Drain active queries, drop idle handles and keep new readers out
        // until the writer closes. Never recapture the original identity.
        let mut readers = self
            .inner
            .ro
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        identity.verify_write(path, None)?;
        *readers = Self::readers(identity.path());
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        identity.verify_write(path, Some(&conn))?;
        // If this is the last WAL client, keep the sidecars needed by
        // readers on the read-only mount. This does not enable WAL.
        conn.file_control(
            rusqlite::DEFAULT_NAME,
            rusqlite::FileControl::PersistWal(&mut 1),
        )?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        identity.verify_write(path, Some(&tx))?;
        update_book(&tx, asin, expected_id, allow_unknown_schema)?;
        identity.verify_write(path, Some(&tx))?;
        tx.commit()?;
        Ok(())
    }

    /// Run a synchronous closure against a pooled read-only connection
    /// inside `spawn_blocking`. The closure returns a `rusqlite::Result`;
    /// any error (pool, db, join) is collapsed into `DbError`.
    pub async fn ro<R, F>(&self, f: F) -> Result<R, DbError>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let pool = self.inner.clone();
        tokio::task::spawn_blocking(move || -> Result<R, DbError> {
            let readers = pool.ro.read().unwrap_or_else(PoisonError::into_inner);
            pool.identity.verify_read(None)?;
            let conn = readers.get()?;
            pool.identity.verify_read(Some(&conn))?;
            let result = f(&conn);
            pool.identity.verify_read(Some(&conn))?;
            Ok(result?)
        })
        .await
        .map_err(|e| DbError::Join(e.to_string()))?
    }
}

/// One-shot read-only connection for startup checks and tests.
pub struct Library {
    conn: Connection,
}

impl Library {
    /// Open Libation's SQLite DB read-only with a 5s busy timeout.
    pub fn open_ro(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self { conn })
    }

    pub fn ping(&self) -> rusqlite::Result<()> {
        ping(&self.conn)
    }

    pub fn book_id_for_asin(&self, asin: &str) -> rusqlite::Result<Option<i64>> {
        book_id_for_asin(&self.conn, asin)
    }

    pub fn check_schema(&self) -> rusqlite::Result<(SchemaStatus, Option<String>)> {
        check_schema(&self.conn)
    }

    pub fn list_books(&self) -> rusqlite::Result<Vec<BookView>> {
        list_books(&self.conn)
    }

    pub fn get_book_by_asin(&self, asin: &str) -> rusqlite::Result<Option<BookDetail>> {
        get_book_by_asin(&self.conn, asin)
    }
}

// ---- Free query functions (the single SQL surface). --------------------

/// Check the actual browsing projections without scanning or sorting
/// the library. Stepping each statement lets SQLite detect schema changes
/// even on a pooled connection with cached statements. Empty is healthy.
pub fn ping(conn: &Connection) -> rusqlite::Result<()> {
    for sql in [
        LIST_BOOKS_SQL,
        GET_BOOK_SQL,
        CONTRIBUTORS_SQL,
        SERIES_SQL,
        SUPPLEMENTS_SQL,
    ] {
        let mut stmt = conn.prepare_cached(&format!("{sql} LIMIT 0"))?;
        stmt.raw_query().next()?;
    }
    conn.query_row("SELECT BookId FROM Books LIMIT 1", [], |_| Ok(()))
        .optional()?;
    Ok(())
}

/// Require active library membership for writes. Keep deleted matches
/// in the result set so query_one still rejects an ambiguous ASIN.
pub fn book_id_for_asin(conn: &Connection, asin: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_one(
        "SELECT CASE WHEN lb.IsDeleted = 0 THEN b.BookId END
         FROM Books b LEFT JOIN LibraryBooks lb ON lb.BookId = b.BookId
         WHERE b.AudibleProductId = ?1",
        params![asin],
        |r| r.get::<_, Option<i64>>(0),
    )
    .optional()
    .map(Option::flatten)
}

pub(crate) fn has_status_triggers(conn: &Connection) -> rusqlite::Result<bool> {
    // SQLite's direct change count excludes trigger effects. No trigger
    // on this table has been validated for the supported Libation schema.
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger'
         AND tbl_name='UserDefinedItem' COLLATE NOCASE)",
        [],
        |r| r.get(0),
    )
}

/// Any error drops the enclosing transaction without committing.
fn update_book(
    tx: &rusqlite::Transaction<'_>,
    asin: &str,
    expected_id: i64,
    allow_unknown_schema: bool,
) -> Result<(), RequeueError> {
    let schema = Schema::inspect(tx);
    schema
        .check(allow_unknown_schema)
        .and_then(|_| schema.check_layout(tx))
        .map_err(|why| RequeueError::Refused(why, schema.migration().map(str::to_owned)))?;
    if let Schema::Unrecognized(head) = schema {
        tracing::warn!(migration = %head, "ALLOW_UNKNOWN_SCHEMA permits unrecognized writable schema");
    }

    match book_id_for_asin(tx, asin) {
        Ok(Some(id)) if id == expected_id => {}
        Ok(None) => return Err(RequeueError::TargetMissing),
        Ok(Some(_)) | Err(rusqlite::Error::QueryReturnedMoreThanOneRow) => {
            return Err(RequeueError::TargetMismatch);
        }
        Err(err) => return Err(err.into()),
    }

    let before = tx.total_changes();
    let changed = tx.execute(
        "UPDATE UserDefinedItem SET BookStatus = 0 WHERE BookId = ?1",
        params![expected_id],
    )?;
    if changed != 1 {
        return Err(RequeueError::RowCount(changed));
    }
    if tx.total_changes().checked_sub(before) != Some(1) {
        return Err(RequeueError::Refused(Issue::SideEffects, None));
    }
    Ok(())
}

/// An empty history has no head. A failed query must remain an error even
/// when the operator explicitly accepts unrecognized migration IDs.
pub fn check_schema(conn: &Connection) -> rusqlite::Result<(SchemaStatus, Option<String>)> {
    let head = conn
        .query_row(
            "SELECT MigrationId FROM __EFMigrationsHistory ORDER BY MigrationId DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .filter(|id| !id.trim().is_empty());
    let status = match &head {
        Some(id) if KNOWN_GOOD_MIGRATIONS.contains(&id.as_str()) => SchemaStatus::Known,
        _ => SchemaStatus::Unknown,
    };
    Ok((status, head))
}

/// List every undeleted book with its authors and narrators.
pub fn list_books(conn: &Connection) -> rusqlite::Result<Vec<BookView>> {
    let mut stmt = conn.prepare(LIST_BOOKS_SQL)?;
    let books = stmt
        .query_map([], map_book_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(books)
}

/// Look up the full detail record for a single ASIN.
pub fn get_book_by_asin(conn: &Connection, asin: &str) -> rusqlite::Result<Option<BookDetail>> {
    let mut stmt = conn.prepare(GET_BOOK_SQL)?;
    let detail = stmt.query_row(params![asin], map_detail_row).optional()?;
    let Some(mut detail) = detail else {
        return Ok(None);
    };

    // Authors + narrators + publishers in one pass over the contributors table.
    let mut authors = Vec::new();
    let mut narrators = Vec::new();
    let mut publishers = Vec::new();
    let mut contrib_stmt = conn.prepare(CONTRIBUTORS_SQL)?;
    let mut rows = contrib_stmt.query(params![detail.view.book_id])?;
    while let Some(row) = rows.next()? {
        let role: i64 = row.get(0)?;
        let name: String = row.get(1)?;
        let name = decode_entities(&name);
        match role {
            1 => authors.push(name),
            2 => narrators.push(name),
            3 => publishers.push(name),
            _ => {} // Unknown roles are tolerated, just ignored on the detail page.
        }
    }
    detail.view.authors = authors;
    detail.view.narrators = narrators;
    detail.publishers = publishers;

    // Series entries (zero or more).
    let mut series = Vec::new();
    let mut series_stmt = conn.prepare(SERIES_SQL)?;
    let mut rows = series_stmt.query(params![detail.view.book_id])?;
    while let Some(row) = rows.next()? {
        let name: Option<String> = row.get(0)?;
        let order: Option<String> = row.get(1)?;
        if let Some(name) = name {
            series.push(SeriesEntry {
                name: decode_entities(&name),
                order,
            });
        }
    }
    detail.series = series;

    // Supplement URLs (zero or more). We surface them as outbound
    // links and never fetch the bytes ourselves.
    let mut supplements = Vec::new();
    let mut supp_stmt = conn.prepare(SUPPLEMENTS_SQL)?;
    let mut rows = supp_stmt.query(params![detail.view.book_id])?;
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        if !url.is_empty() {
            supplements.push(url);
        }
    }
    detail.supplements = supplements;

    Ok(Some(detail))
}

fn map_book_row(row: &Row<'_>) -> rusqlite::Result<BookView> {
    // Subtitle is TEXT NOT NULL in the schema; empty string = no subtitle.
    let subtitle: String = row.get(3)?;
    let title: String = row.get(2)?;
    let authors_concat: Option<String> = row.get(13)?;
    let narrators_concat: Option<String> = row.get(14)?;
    Ok(BookView {
        book_id: row.get(0)?,
        asin: row.get(1)?,
        title: decode_entities(&title),
        subtitle: if subtitle.is_empty() {
            None
        } else {
            Some(decode_entities(&subtitle))
        },
        length_minutes: row.get(4)?,
        locale: row.get(5)?,
        language: row.get(6)?,
        date_published: row.get(7)?,
        book_status: row.get(8)?,
        is_finished: row.get::<_, i64>(9)? != 0,
        date_added: row.get(10)?,
        is_audible_plus: row.get::<_, i64>(11)? != 0,
        absent_from_last_scan: row.get::<_, i64>(12)? != 0,
        authors: split_and_decode(authors_concat),
        narrators: split_and_decode(narrators_concat),
    })
}

fn map_detail_row(row: &Row<'_>) -> rusqlite::Result<BookDetail> {
    let subtitle: String = row.get(3)?;
    let title: String = row.get(2)?;
    let description: String = row.get(8)?;
    let picture_large: Option<String> = row.get(9)?;
    Ok(BookDetail {
        view: BookView {
            book_id: row.get(0)?,
            asin: row.get(1)?,
            title: decode_entities(&title),
            subtitle: if subtitle.is_empty() {
                None
            } else {
                Some(decode_entities(&subtitle))
            },
            length_minutes: row.get(4)?,
            locale: row.get(5)?,
            language: row.get(6)?,
            date_published: row.get(7)?,
            book_status: row.get(10)?,
            is_finished: row.get::<_, i64>(11)? != 0,
            date_added: row.get(12)?,
            is_audible_plus: row.get::<_, i64>(13)? != 0,
            absent_from_last_scan: row.get::<_, i64>(14)? != 0,
            authors: Vec::new(), // populated by get_book_by_asin
            narrators: Vec::new(),
        },
        // Description is full HTML markup; downstream callers run
        // `html::paragraphs` on it so the template gets plain-text
        // paragraphs and askama's auto-escape does the rest.
        description,
        publishers: Vec::new(),
        series: Vec::new(),
        picture_large_id: picture_large.filter(|s| !s.is_empty()),
        supplements: Vec::new(),
    })
}

fn split_and_decode(opt: Option<String>) -> Vec<String> {
    match opt {
        None => Vec::new(),
        Some(s) if s.is_empty() => Vec::new(),
        Some(s) => s.split("|||").map(decode_entities).collect(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const ASIN: &str = "B08G9RZBTT";

    #[tokio::test]
    async fn wal_requeue_releases_old_readers_and_preserves_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let external = Connection::open(&db).unwrap();
        external
            .execute_batch("PRAGMA journal_mode=WAL; UPDATE Books SET Title = 'Live title'")
            .unwrap();
        let pool = LibraryPool::open(&db).unwrap();
        let detail = |conn: &Connection| get_book_by_asin(conn, ASIN);
        let before = pool.ro(detail).await.unwrap().unwrap().view;
        assert_eq!(before.title, "Live title");
        drop(external);
        assert!(pool.inner.ro.read().unwrap().state().idle_connections > 0);
        pool.requeue_book(&db, ASIN, before.book_id, false).unwrap();
        assert_eq!(pool.inner.ro.read().unwrap().state().connections, 0);
        for name in ["library.db-wal", "library.db-shm"] {
            assert!(dir.path().join(name).is_file());
        }
        let after = pool.ro(detail).await.unwrap().unwrap().view;
        assert_eq!(after.book_status, 0);
        assert_eq!(after.title, before.title);
    }

    #[tokio::test]
    async fn same_library_asin_changes_between_lookup_and_write_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let pool = LibraryPool::open(&db).unwrap();
        let expected = pool
            .ro(|conn| book_id_for_asin(conn, ASIN))
            .await
            .unwrap()
            .unwrap();
        let external = Connection::open(&db).unwrap();
        let other = book_id_for_asin(&external, "B07L8CWQVG").unwrap().unwrap();

        // Simulate an import after the handler has resolved the original
        // book. The ASIN becomes ambiguous, then moves.
        for (id, asin) in [(other, ASIN), (expected, "OLD")] {
            external
                .execute(
                    "UPDATE Books SET AudibleProductId = ?1 WHERE BookId = ?2",
                    params![asin, id],
                )
                .unwrap();
            assert!(matches!(
                pool.requeue_book(&db, ASIN, expected, true),
                Err(RequeueError::TargetMismatch)
            ));
            assert!(list_books(&external)
                .unwrap()
                .iter()
                .all(|book| book.book_status == 1));
        }
    }

    #[tokio::test]
    async fn removal_between_lookup_and_write_is_rechecked_in_the_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let pool = LibraryPool::open(&db).unwrap();
        let id = pool
            .ro(|conn| book_id_for_asin(conn, ASIN))
            .await
            .unwrap()
            .unwrap();
        let external = Connection::open(&db).unwrap();
        for sql in [
            "UPDATE LibraryBooks SET IsDeleted = 1 WHERE BookId = ?1",
            "DELETE FROM LibraryBooks WHERE BookId = ?1",
            "UPDATE Books SET AudibleProductId = 'GONE' WHERE BookId = ?1",
        ] {
            external.execute(sql, [id]).unwrap();
            assert!(matches!(
                pool.requeue_book(&db, ASIN, id, true),
                Err(RequeueError::TargetMissing)
            ));
            let status: i64 = external
                .query_one(
                    "SELECT BookStatus FROM UserDefinedItem WHERE BookId = ?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(status, 1);
        }
    }

    #[tokio::test]
    async fn replacement_between_lookup_and_write_invalidates_the_whole_pool() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let old = dir.path().join("old.db");
        std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
        let pool = LibraryPool::open(&db).unwrap();
        let id = pool
            .ro(|c| book_id_for_asin(c, ASIN))
            .await
            .unwrap()
            .unwrap();
        let writer = pool.clone();

        // Pause at the same boundary as the handler, without relying on timing.
        std::fs::rename(&db, &old).unwrap();
        std::fs::copy(&old, &db).unwrap();
        assert!(matches!(
            writer.requeue_book(&db, ASIN, id, true),
            Err(RequeueError::Identity(IdentityError::Replaced))
        ));
        for path in [&db, &old] {
            let lib = Library::open_ro(path).unwrap();
            assert_eq!(
                lib.get_book_by_asin(ASIN)
                    .unwrap()
                    .unwrap()
                    .view
                    .book_status,
                1
            );
        }
        std::fs::rename(&old, &db).unwrap();
        assert!(matches!(pool.ro(ping).await, Err(DbError::Identity(_))));
    }

    #[test]
    fn unexpected_indirect_changes_and_statement_errors_roll_back() {
        // Connection-local triggers exercise the second line of defense
        // independently of the guard against persistent library triggers.
        for action in [
            "UPDATE UserDefinedItem SET BookStatus=0 WHERE BookId != new.BookId",
            "SELECT RAISE(FAIL, 'after update')",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("library.db");
            std::fs::copy("tests/fixtures/sample.db", &db).unwrap();
            let mut conn = Connection::open(db).unwrap();
            let id = book_id_for_asin(&conn, ASIN).unwrap().unwrap();
            conn.execute_batch(&format!("CREATE TEMP TRIGGER side_effect AFTER UPDATE ON UserDefinedItem BEGIN {action}; END;")).unwrap();
            let tx = conn.transaction().unwrap();
            let err = update_book(&tx, ASIN, id, false).unwrap_err();
            if action.starts_with("UPDATE") {
                assert!(matches!(err, RequeueError::Refused(Issue::SideEffects, _)));
            } else {
                assert!(matches!(err, RequeueError::Db(_)));
            }
            drop(tx);
            assert!(list_books(&conn)
                .unwrap()
                .iter()
                .all(|book| book.book_status == 1));
        }
    }
}
