//! The local SQLite store. One file, WAL mode, FTS5.

pub mod accounts;
mod action_folders;
pub mod addresses;
#[cfg(test)]
mod addresses_tests;
mod apply_local;
#[cfg(test)]
mod apply_local_tests;
mod apply_single;
#[cfg(test)]
mod apply_single_tests;
pub mod calendar;
#[cfg(test)]
mod calendar_events_tests;
pub mod calendar_outbox;
#[cfg(test)]
mod calendar_outbox_claim_tests;
mod calendar_outbox_clear;
#[cfg(test)]
mod calendar_outbox_clear_event_tests;
#[cfg(test)]
mod calendar_outbox_clear_tests;
mod calendar_outbox_debug;
#[cfg(test)]
mod calendar_outbox_doubt_tests;
mod calendar_outbox_edit;
#[cfg(test)]
mod calendar_outbox_edit_tests;
#[cfg(test)]
mod calendar_outbox_event_tests;
mod calendar_outbox_read;
#[cfg(test)]
mod calendar_outbox_read_tests;
mod calendar_outbox_row;
#[cfg(test)]
mod calendar_outbox_send_tests;
#[cfg(test)]
mod calendar_outbox_tests;
#[cfg(test)]
mod calendar_outbox_undo_tests;
pub mod calendar_overlay;
mod calendar_overlay_event;
#[cfg(test)]
mod calendar_overlay_event_tests;
#[cfg(test)]
mod calendar_overlay_tests;
#[cfg(test)]
mod calendar_tests;
mod calendar_view;
#[cfg(test)]
mod calendar_view_tests;
pub mod drafts;
pub mod drafts_folder;
#[cfg(test)]
mod drafts_folder_tests;
#[cfg(test)]
mod drafts_tests;
pub mod filter;
pub mod invitation_answer;
#[cfg(test)]
pub(crate) mod invitation_answer_tests;
#[cfg(test)]
pub(crate) mod invitation_read_tests;
pub mod invitation_view;
#[cfg(test)]
mod invitation_view_tests;
pub mod invitations;
#[cfg(test)]
pub(crate) mod invitations_tests;
pub mod migrations;
pub mod notes;
#[cfg(test)]
mod notes_key_tests;
mod notes_read;
#[cfg(test)]
mod notes_span_tests;
#[cfg(test)]
mod notes_tests;
#[cfg(test)]
mod notes_write_tests;
pub mod outbox;
mod outbox_drafts;
#[cfg(test)]
mod outbox_drafts_tests;
#[cfg(test)]
mod outbox_tests;
mod rollup;
#[cfg(test)]
mod search_text_tests;
pub mod snoozes;
#[cfg(test)]
mod snoozes_edge_tests;
#[cfg(test)]
mod snoozes_return_tests;
#[cfg(test)]
mod snoozes_single_tests;
#[cfg(test)]
mod snoozes_tests;
#[cfg(test)]
mod snoozes_view_tests;
pub mod sync_read;
mod sync_write;
#[cfg(test)]
mod sync_write_tests;
mod targets;
#[cfg(test)]
mod targets_tests;
pub mod view;
#[cfg(test)]
mod view_attachments_tests;
mod view_labels;
mod view_saved;
#[cfg(test)]
mod view_saved_tests;
mod view_sidebar;
#[cfg(test)]
mod view_sidebar_tests;
mod view_targets;
#[cfg(test)]
mod view_targets_tests;
#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod view_unified_tests;
#[cfg(test)]
mod vouched_tests;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use accounts::AccountRow;
pub use addresses::{AddressEntry, MAX_SUGGESTIONS};
pub use sync_read::{StoreCounts, StoredBody, StoredHit, SyncStateRow, fts_query};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::error::ErrorClass;
use crate::paths::{create_private_dir, create_private_file, restrict_to_owner};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot create {}: {source}", .path.display())]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "database schema version {found} is newer than this build supports ({supported}); upgrade rail"
    )]
    TooNew { found: i64, supported: i64 },
    #[error(
        "the store is at schema version {found}, not {expected}; start the daemon so it can set the store up"
    )]
    NotSetUp { found: i64, expected: i64 },
    #[error(
        "store migration {version} would leave {table} rows pointing at missing {parent} rows; the store was left at its previous version"
    )]
    BrokenReference {
        version: i64,
        table: String,
        parent: String,
    },
}

impl StoreError {
    /// Busy or locked databases clear up on their own, and so does an older store: the
    /// daemon's writer migrates it when it opens it. Everything else will not, a store newer
    /// than this build included.
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::Sqlite(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) =>
            {
                ErrorClass::Transient
            }
            Self::NotSetUp { found, expected } if found < expected => ErrorClass::Transient,
            Self::Sqlite(_)
            | Self::CreateDir { .. }
            | Self::TooNew { .. }
            | Self::NotSetUp { .. }
            | Self::BrokenReference { .. } => ErrorClass::Permanent,
        }
    }
}

/// How long any connection waits for another's write lock before it reports busy. The writer
/// commits a batch in milliseconds; the account pipeline's upserts are as short.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            create_private_dir(parent).map_err(|source| StoreError::CreateDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        create_private_file(path).map_err(|source| StoreError::CreateDir {
            path: path.to_path_buf(),
            source,
        })?;
        let conn = Connection::open(path)?;
        restrict_to_owner(path).map_err(|source| StoreError::CreateDir {
            path: path.to_path_buf(),
            source,
        })?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    /// A store at `path` migrated only up to `version`, as an older build left it, with no
    /// version check. For upgrade tests here and in the binary's crate; never in a build that
    /// ships (the `test-gates` feature).
    #[cfg(any(test, feature = "test-gates"))]
    pub fn open_at_version(path: &Path, version: i64) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrations::migrate_up_to(&mut conn, version)?;
        Ok(Self { conn })
    }

    /// A connection that can only read, for the sync engine and search. The database must
    /// already exist and be migrated (the daemon opens it with `Store::open` first); a missing
    /// file is an error, never a new empty database.
    pub fn open_reader(path: &Path) -> Result<Self, StoreError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", "ON")?;
        let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if found != migrations::LATEST_VERSION {
            return Err(StoreError::NotSetUp {
                found,
                expected: migrations::LATEST_VERSION,
            });
        }
        Ok(Self { conn })
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        migrations::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Hand the connection back; used by tests and by the Phase 2 writer actor.
    pub fn into_connection(self) -> Connection {
        self.conn
    }

    pub fn schema_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests;
