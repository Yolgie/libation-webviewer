//! Shared decisions for startup, page snapshots and the final write check.
//! An observation never grants permission to skip a later check.
use std::path::Path;

use crate::db::{self, IdentityError, SchemaStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Identity(IdentityError),
    NoWriter,
    Startup,
    UnknownMigration,
    MissingMigration,
    HistoryError,
    ReadFailure,
    SideEffects,
}

impl Issue {
    /// Safe to render. SQLite errors, mount paths and other details stay in logs.
    pub fn guidance(self) -> &'static str {
        match self {
            Self::Identity(IdentityError::Replaced) =>
                "The library file changed or became unavailable. Stop the viewer and Libation before restoring. Verify the mounts and restart the viewer container.",
            Self::Identity(IdentityError::WrongMount) =>
                "Cannot verify the writable library. Make sure both mounts point to the same database and directory, then recreate the viewer container.",
            Self::NoWriter =>
                "This viewer is read-only. To enable requeue, configure LIBATION_DB_RW for the same library and recreate the viewer container.",
            Self::Startup =>
                "The library failed the schema check at startup. Restart the viewer container to repeat the check.",
            Self::UnknownMigration =>
                "Upgrade the viewer. Pull a viewer image that supports this schema and recreate the viewer container.",
            Self::MissingMigration | Self::HistoryError =>
                "The viewer could not read a migration ID from the library. Check the database mount and migration history. After fixing the problem, restart the viewer container.",
            Self::ReadFailure =>
                "The viewer could not read the library. Check the database mount and viewer logs. If Libation was upgraded, pull a compatible viewer image and recreate the viewer container.",
            Self::SideEffects =>
                "The library has an unverified trigger or additional changes. No changes were committed. Check compatibility before retrying.",
        }
    }
}

pub fn configured_writer(startup_ok: bool, path: Option<&Path>) -> Result<&Path, Issue> {
    if !startup_ok {
        return Err(Issue::Startup);
    }
    path.ok_or(Issue::NoWriter)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Schema {
    Known(String),
    Unrecognized(String),
    Missing,
    Unreadable,
}

impl Schema {
    pub fn inspect(conn: &rusqlite::Connection) -> Self {
        match db::check_schema(conn) {
            Ok((SchemaStatus::Known, Some(id))) => Self::Known(id),
            Ok((SchemaStatus::Unknown, Some(id))) => Self::Unrecognized(id),
            Ok((_, None)) => Self::Missing,
            Err(err) => {
                tracing::warn!(?err, "could not read migration history");
                Self::Unreadable
            }
        }
    }

    pub fn migration(&self) -> Option<&str> {
        match self {
            Self::Known(id) | Self::Unrecognized(id) => Some(id),
            _ => None,
        }
    }

    pub fn check(&self, allow_unknown: bool) -> Result<(), Issue> {
        match self {
            Self::Known(_) => Ok(()),
            Self::Unrecognized(_) if allow_unknown => Ok(()),
            Self::Unrecognized(_) => Err(Issue::UnknownMigration),
            Self::Missing => Err(Issue::MissingMigration),
            Self::Unreadable => Err(Issue::HistoryError),
        }
    }

    /// The migration ID alone cannot establish that the database still
    /// supports our queries or that the update has no trigger side effects.
    pub fn check_layout(&self, conn: &rusqlite::Connection) -> Result<(), Issue> {
        db::ping(conn).map_err(|err| {
            tracing::warn!(?err, "library read probe failed");
            self.read_failure()
        })?;
        match db::has_status_triggers(conn) {
            Ok(false) => Ok(()),
            Ok(true) => Err(Issue::SideEffects),
            Err(err) => {
                tracing::warn!(?err, "could not check library triggers");
                Err(self.read_failure())
            }
        }
    }

    pub fn read_failure(&self) -> Issue {
        if matches!(self, Self::Unrecognized(_)) {
            Issue::UnknownMigration
        } else {
            Issue::ReadFailure
        }
    }

    /// A changed file invalidates any schema observation. Otherwise,
    /// explain the current migration before recommending a startup retry.
    pub fn page_issue(&self, blocked: Option<Issue>, allow_unknown: bool) -> Option<Issue> {
        match blocked {
            Some(Issue::Identity(_)) => blocked,
            _ => self.check(allow_unknown).err().or(blocked),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Known(_) => "Recognized for requeue",
            Self::Unrecognized(_) => "Unrecognized for requeue",
            Self::Missing | Self::Unreadable => "Compatibility unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_only_applies_to_present_unrecognized_ids() {
        for allow in [true, false] {
            assert_eq!(Schema::Known("a".into()).check(allow), Ok(()));
            assert_eq!(Schema::Missing.check(allow), Err(Issue::MissingMigration));
            assert_eq!(Schema::Unreadable.check(allow), Err(Issue::HistoryError));
            assert_eq!(Schema::Unrecognized("b".into()).check(allow).is_ok(), allow);
        }
    }
}
