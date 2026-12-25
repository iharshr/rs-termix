//! Storage failures a caller can act on. No SQL, values or directories are kept.
use std::{fmt, io::ErrorKind};

/// Carried inside the `anyhow::Error` returned by [`crate::Store`]; use
/// `error.downcast_ref::<StoreError>()` to tell the cases apart.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreError {
    /// Another connection kept its lock for longer than the busy timeout.
    Busy,
    /// Damaged, truncated or not SQLite. Names the newest automatic backup
    /// beside the database, if there is one.
    Corrupt {
        backup: Option<String>,
    },
    /// The file or its directory cannot be opened or written.
    ReadOnly,
    DiskFull,
    Constraint,
    /// Written by a later release. Nothing was changed.
    NewerSchema {
        found: i64,
        supported: i64,
    },
    /// Anything else, with the SQLite result code when there is one.
    Other {
        code: Option<i32>,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => {
                f.write_str("The profile database is in use by another process. Try again shortly.")
            }
            Self::Corrupt { backup } => {
                f.write_str("The profile database is damaged or is not an rs-termix database.")?;
                match backup {
                    Some(name) => write!(f, " The latest automatic backup beside it is {name}."),
                    None => Ok(()),
                }
            }
            Self::ReadOnly => f.write_str(
                "The profile database cannot be opened or written. Check the permissions of the file and its folder.",
            ),
            Self::DiskFull => {
                f.write_str("The disk is full. Free some space for the profile database.")
            }
            Self::Constraint => f.write_str("A saved record already uses these values."),
            Self::NewerSchema { found, supported } => write!(
                f,
                "The profile database was written by a newer rs-termix (schema {found}, this version supports {supported}). Update rs-termix to open it."
            ),
            Self::Other { code } => {
                f.write_str("Profile database operation failed")?;
                match code {
                    Some(code) => write!(f, " (SQLite code {code})"),
                    None => Ok(()),
                }
            }
        }
    }
}
impl std::error::Error for StoreError {}

pub(super) fn db_error(error: sqlx::Error) -> anyhow::Error {
    match error {
        sqlx::Error::Io(error) => io_error(error),
        sqlx::Error::PoolTimedOut => StoreError::Busy.into(),
        error => from_code(
            error
                .as_database_error()
                .and_then(|e| e.code())
                .and_then(|code| code.parse().ok()),
        )
        .into(),
    }
}

pub(super) fn io_error(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => StoreError::ReadOnly,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => StoreError::DiskFull,
        _ => StoreError::Other { code: None },
    }
    .into()
}

fn from_code(code: Option<i32>) -> StoreError {
    // The low byte is the primary result; extended codes only refine it.
    match code.map(|code| code & 0xff) {
        Some(5 | 6) => StoreError::Busy, // BUSY, LOCKED
        Some(11 | 26) => StoreError::Corrupt { backup: None }, // CORRUPT, NOTADB
        Some(3 | 8 | 14) => StoreError::ReadOnly, // PERM, READONLY, CANTOPEN
        Some(13) => StoreError::DiskFull,
        Some(19) => StoreError::Constraint,
        _ => StoreError::Other { code },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewHost, Store};

    fn host(address: &str) -> NewHost {
        NewHost {
            name: "Synthetic".into(),
            address: address.into(),
            port: 22,
            username: "tester".into(),
            folder: "x".repeat(4000),
            tags: vec![],
            pinned: false,
        }
    }
    fn kind(error: anyhow::Error) -> StoreError {
        error.downcast_ref::<StoreError>().unwrap().clone()
    }

    #[tokio::test]
    async fn sqlite_failures_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let store = Store::open(&path).await.unwrap();
        store.add_host(host("one.invalid")).await.unwrap();
        let duplicate = store.add_host(host("one.invalid")).await.unwrap_err();
        assert!(!format!("{duplicate:?}").contains("one.invalid"));
        assert_eq!(kind(duplicate), StoreError::Constraint);

        let reader = Store::open_read_only(&path).await.unwrap();
        assert_eq!(
            kind(reader.add_host(host("two.invalid")).await.unwrap_err()),
            StoreError::ReadOnly
        );

        let other = Store::open(&path).await.unwrap();
        sqlx::raw_sql("PRAGMA busy_timeout=20")
            .execute(&other.pool)
            .await
            .unwrap();
        let lock = store.write_tx().await.unwrap();
        assert_eq!(
            kind(other.add_host(host("two.invalid")).await.unwrap_err()),
            StoreError::Busy
        );
        drop(lock);

        sqlx::raw_sql("PRAGMA max_page_count=1")
            .execute(&other.pool)
            .await
            .unwrap();
        let mut full = None;
        for i in 0..50 {
            if let Err(error) = other.add_host(host(&format!("fill-{i}.invalid"))).await {
                full = Some(kind(error));
                break;
            }
        }
        assert_eq!(full, Some(StoreError::DiskFull));
        assert_eq!(
            kind(db_error(sqlx::Error::RowNotFound)).to_string(),
            "Profile database operation failed"
        );
        let missing = dir.path().join("absent/test.db");
        assert_eq!(
            kind(Store::open(&missing).await.err().unwrap()),
            StoreError::ReadOnly
        );
    }
}
