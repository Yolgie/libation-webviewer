//! SQLite's journal, WAL and shared memory files live beside the database.
//! Compare the directory and filename as well as the file, so a second
//! bind mount works but an independent copy or hard link cannot pass.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::Connection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("the opened library is no longer at the read path")]
    Replaced,
    #[error("unable to verify the writable database and journal location")]
    WrongMount,
}

#[derive(Debug, PartialEq, Eq)]
struct Identity {
    #[cfg(unix)]
    file: (u64, u64),
    #[cfg(unix)]
    directory: (u64, u64),
    name: std::ffi::OsString,
}

impl Identity {
    fn read(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let path = path.canonicalize()?;
        let file = path.metadata()?;
        if !file.is_file() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        #[cfg(unix)]
        let parent = path
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .metadata()?;
        Ok(Self {
            #[cfg(unix)]
            file: (file.dev(), file.ino()),
            #[cfg(unix)]
            directory: (parent.dev(), parent.ino()),
            name: path
                .file_name()
                .ok_or(io::ErrorKind::InvalidInput)?
                .to_owned(),
        })
    }

    fn matches(&self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|current| current == *self)
    }

    fn matches_handle(&self, conn: &Connection) -> bool {
        #[cfg(unix)]
        {
            let mut moved = -1;
            if conn
                .file_control(
                    rusqlite::DEFAULT_NAME,
                    rusqlite::FileControl::HasMoved(&mut moved),
                )
                .is_err()
                || moved != 0
            {
                return false;
            }
        }
        conn.path()
            .is_some_and(|path| self.matches(Path::new(path)))
    }
}

#[derive(Debug)]
pub(super) struct LibraryIdentity {
    path: PathBuf,
    original: Identity,
    stale: AtomicBool,
}

impl LibraryIdentity {
    pub(super) fn capture(path: PathBuf) -> io::Result<Self> {
        let original = Identity::read(&path)?;
        Ok(Self {
            path,
            original,
            stale: AtomicBool::new(false),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    // Once any checkout sees a replacement, every clone must stop using
    // this pool, even if the original file later returns to its old name.
    pub(super) fn verify_read(&self, conn: Option<&Connection>) -> Result<(), IdentityError> {
        if !self.original.matches(&self.path)
            || conn.is_some_and(|c| !self.original.matches_handle(c))
        {
            self.stale.store(true, Ordering::Release);
        }
        if self.stale.load(Ordering::Acquire) {
            return Err(IdentityError::Replaced);
        }
        Ok(())
    }

    pub(super) fn verify_write(
        &self,
        path: &Path,
        conn: Option<&Connection>,
    ) -> Result<(), IdentityError> {
        self.verify_read(None)?;
        // Other platforms need a reliable equivalent of device/inode and
        // SQLite's moved-file check before we can enable writes there.
        if !cfg!(unix)
            || !self.original.matches(path)
            || conn.is_some_and(|c| !self.original.matches_handle(c))
        {
            return Err(IdentityError::WrongMount);
        }
        Ok(())
    }
}
