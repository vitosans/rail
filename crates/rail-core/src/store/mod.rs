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
pub mod split_creation;
pub mod splits;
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

/// Model a verified fetch for the synthetic bodies of a fully consented fixture.
/// Call after installing the test split schema and populating the mail cache.
#[cfg(any(test, feature = "test-gates"))]
pub fn mark_split_fixture_bodies(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO split_verified_bodies(message_id)
         SELECT id FROM messages WHERE body_fetched_at IS NOT NULL AND body_text IS NOT NULL
         ON CONFLICT(message_id) DO NOTHING",
        [],
    )
}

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
    #[error("{0}")]
    Split(#[from] splits::SplitStoreError),
    #[error(
        "database schema version {found} is newer than this build supports ({supported}); upgrade rail"
    )]
    TooNew { found: i64, supported: i64 },
    #[error(
        "split schema version {found} is newer than this build supports ({supported}); upgrade rail"
    )]
    SplitSchemaTooNew { found: i64, supported: i64 },
    #[error("the split schema is damaged: {reason}")]
    DamagedSplitSchema { reason: &'static str },
    #[error("another database object depends on split storage")]
    SplitSchemaInUse,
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
            Self::Split(error) => error.class(),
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
            | Self::SplitSchemaTooNew { .. }
            | Self::DamagedSplitSchema { .. }
            | Self::SplitSchemaInUse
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
    unobserved_mail: UnobservedMail,
    /// The writer's current, committed grant. A persisted schema cannot authorize sync.
    pub(crate) splits_active: bool,
    pub(crate) split_semantic_accounts: std::collections::BTreeSet<i64>,
    pub(crate) count_projection_enabled: bool,
    pub(crate) count_projection_watch: bool,
}

/// A reopened writer can receive ordinary mail before the daemon verifies its grant.
/// The first committed change invalidates a retained index. Subsequent writes stay on
/// the stock path, including across restarts while the index is already invalid.
#[derive(Default)]
struct UnobservedMail(std::cell::Cell<bool>);

impl UnobservedMail {
    fn before(&self, conn: &Connection) -> Option<u64> {
        self.0.get().then(|| conn.total_changes())
    }

    fn commit(&self, tx: rusqlite::Transaction<'_>, before: Option<u64>) -> rusqlite::Result<()> {
        let changed = before.is_some_and(|count| count != tx.total_changes());
        if changed {
            splits::invalidate_mail_tracking(&tx)?;
        }
        tx.commit()?;
        if changed {
            self.0.set(false);
        }
        Ok(())
    }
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

    /// Initialize an opt-in fixture before tests seed its split rows directly.
    #[cfg(any(test, feature = "test-gates"))]
    pub fn install_split_schema_for_test(&mut self) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        migrations::install_split_schema(&tx)?;
        tx.commit()?;
        Ok(())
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
        Ok(Self::inactive(conn))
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
        Ok(Self::inactive(conn))
    }

    /// Whether the existing database at `path` holds split storage, at any schema version.
    /// For a reader that finds a store the daemon is still migrating.
    pub(crate) fn split_storage_at(path: &Path) -> Result<bool, StoreError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        migrations::has_split_storage(&conn)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        migrations::migrate(&mut conn)?;
        let observed = if migrations::splits_installed(&conn)? {
            if splits::view::count_projection::installed(&conn) {
                splits::view::count_projection::restore_on_open(&mut conn)?;
            }
            splits::mail_tracking_observed(&conn)?
        } else {
            false
        };
        let store = Self::inactive(conn);
        store.unobserved_mail.0.set(observed);
        Ok(store)
    }

    fn inactive(conn: Connection) -> Self {
        Self {
            conn,
            unobserved_mail: UnobservedMail::default(),
            splits_active: false,
            split_semantic_accounts: Default::default(),
            count_projection_enabled: false,
            count_projection_watch: false,
        }
    }

    #[cfg(test)]
    fn attached(conn: Connection) -> Self {
        let mut store = Self::inactive(conn);
        if migrations::splits_installed(&store.conn).unwrap() {
            store.splits_active = store
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE enabled = 1)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            if store.splits_active {
                store.split_semantic_accounts = store
                    .conn
                    .prepare("SELECT account_id FROM split_accounts")
                    .unwrap()
                    .query_map([], |row| row.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                store.count_projection_watch =
                    splits::view::count_projection::installed(&store.conn);
                store.count_projection_enabled = store.count_projection_watch
                    && !splits::view::count_projection::dormant(&store.conn);
            }
        }
        store
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    fn set_split_accounts(&mut self, accounts: Option<&[i64]>) {
        self.splits_active = accounts.is_some();
        self.split_semantic_accounts = accounts.unwrap_or_default().iter().copied().collect();
        self.unobserved_mail.0.set(false);
        self.count_projection_enabled = false;
        if !self.splits_active {
            self.count_projection_watch = false;
        }
    }

    /// Apply one split command on the existing writer connection in one transaction.
    /// Successful budget pauses commit their state; errors roll back the whole command.
    pub fn split_write(
        &mut self,
        write: &splits::SplitWrite,
        now: i64,
    ) -> Result<splits::SplitWriteOutcome, splits::SplitStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        #[cfg(any(test, feature = "test-gates"))]
        let count_acquired = std::time::Instant::now();
        let snapshot = match write {
            splits::SplitWrite::StartReconcile { snapshot }
            | splits::SplitWrite::BeginReconcile { snapshot }
            | splits::SplitWrite::Reconcile { snapshot } => Some(snapshot),
            _ => None,
        };
        let outcome = splits::apply(&tx, write, now)?;
        let disabling = matches!(write, splits::SplitWrite::Deactivate)
            || snapshot
                .is_some_and(|snapshot| !snapshot.enabled || !splits::target_ready(snapshot))
            || matches!(&outcome, splits::SplitWriteOutcome::Finished(Some(state)) if !state.enabled || !state.ready);
        // A changed grant fences the writer's previous account set immediately.
        // Reconciliation enables the new set only after it validates that grant.
        let changed_grant = matches!(
            (write, &outcome),
            (
                splits::SplitWrite::RecordConsent { .. },
                splits::SplitWriteOutcome::Applied(true)
            )
        );
        let suspended = changed_grant
            || matches!(
                write,
                splits::SplitWrite::SuspendProjection | splits::SplitWrite::RevokeConsent
            );
        // Keep a narrowed recheck scope while mail is untouched. An ordinary
        // edit during the gap invalidates the old checkpoint in its transaction.
        let watch_unobserved = changed_grant && splits::mail_tracking_observed(&tx)?;
        if disabling || suspended {
            splits::view::count_projection::retire(&tx)?;
        } else if self.splits_active && self.count_projection_enabled {
            splits::view::count_projection::foreground(&tx);
        }
        tx.commit()?;
        #[cfg(any(test, feature = "test-gates"))]
        splits::view::count_projection::timed(
            match write {
                splits::SplitWrite::StartReconcile { .. }
                | splits::SplitWrite::BeginReconcile { .. } => "begin",
                splits::SplitWrite::ReconcilePage { .. } => "reconcile_page",
                splits::SplitWrite::FinishReconcile { .. } => "finish",
                _ => "split",
            },
            count_acquired,
        );
        if disabling || suspended {
            self.set_split_accounts(None);
            self.unobserved_mail.0.set(watch_unobserved);
        } else if let Some(snapshot) = snapshot {
            self.set_split_accounts(Some(&snapshot.consented_accounts));
        }
        Ok(outcome)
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
