//! Finding the daemon, and starting it when nobody answers. An advisory lock on `rail.lock`
//! makes sure that clients starting together spawn exactly one daemon. The running daemon
//! holds `daemon.lock` for its whole life and releases it only after removing its socket, so a
//! client that finds the daemon silent waits on that lock before it clears the socket and
//! spawns a successor, unless the socket answers meanwhile: then the daemon was only starting.
//! A daemon in another runtime directory that holds this data directory's store lock
//! (`store_lock`) is never replaced: the client says so instead of starting one that must
//! refuse.

use std::cmp::Ordering;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::UnixStream;
use tokio::sync::Mutex as AsyncMutex;

use super::client::{CallError, DaemonClient};
use super::store_lock::{store_held_after_start, store_in_use};
use super::version;
use super::wire::PROTOCOL_VERSION;
use crate::error::ErrorClass;
use crate::ops::op::{DaemonStop, Operation, names};
use crate::ops::{DaemonStopRequest, ErrorCode, HelloResponse, OpError};
use crate::paths::{Paths, canonical_dir, create_private_dir};

/// The operations a client may send again after the connection closed under them: they only
/// read, or (`pending.cancel`, `sync.now`, `search`, `body.fetch`) have the same effect however often they
/// run, or are `action.apply` and `draft.send` (the client token finds the row a first try
/// made), `draft.save` (the token finds the draft a first create made; an update writes the
/// same draft again), `draft.push` (the token finds the row; a second push folds into it),
/// `draft.import` (a second import answers the draft the first made), `snooze.set` (the token
/// finds the archive a first try made; a snooze already held only takes the time again),
/// `snooze.clear` (a thread back already is left alone), `action.undo`, `action.retry` and
/// `draft.discard`.
const RETRY_SAFE: [&str; 24] = [
    names::STATUS,
    names::ACCOUNTS_LIST,
    names::PRESETS_LIST,
    names::PRESET_FETCH,
    names::GUIDE_PROVIDER,
    names::PENDING_WAIT,
    names::PENDING_CANCEL,
    names::DAEMON_INFO,
    names::SYNC_STATUS,
    names::SYNC_NOW,
    names::SEARCH,
    names::BODY_FETCH,
    names::ACTION_APPLY,
    names::ACTION_UNDO,
    names::ACTION_RETRY,
    names::DRAFT_SAVE,
    names::DRAFT_SEND,
    names::DRAFT_DISCARD,
    names::DRAFT_PUSH,
    names::DRAFT_IMPORT,
    names::SNOOZE_SET,
    names::SNOOZE_CLEAR,
    // Reads that cache: fetching the same picture again changes nothing.
    names::ATTACHMENT_IMAGE,
    names::IMAGE_REMOTE,
];

/// True when `operation` may be sent again on a fresh connection.
pub fn retry_safe(operation: &str) -> bool {
    RETRY_SAFE.contains(&operation)
}

/// Rail's version, which the daemon and its clients must share.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// When this Rail was built, in unix seconds; orders two builds of the same version.
pub const BUILD: u64 = parse_build(env!("RAIL_BUILD"));

/// `text` as a number, at compile time; anything but digits, or an overflow, stops the build.
const fn parse_build(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut value: u64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let digit = bytes[i];
        assert!(digit.is_ascii_digit(), "RAIL_BUILD must be digits");
        let next = match value.checked_mul(10) {
            Some(shifted) => shifted.checked_add((digit - b'0') as u64),
            None => None,
        };
        value = match next {
            Some(next) => next,
            None => panic!("RAIL_BUILD overflows u64"),
        };
        i += 1;
    }
    value
}
/// How long a client waits for a daemon it started.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client waits for a daemon that stopped answering to release `daemon.lock`.
pub const DAEMON_EXIT_TIMEOUT: Duration = Duration::from_secs(35);
/// `sun_path` is 104 bytes on macOS (108 on Linux); stay under the smaller.
pub const MAX_SOCKET_PATH: usize = 103;
const POLL: Duration = Duration::from_millis(50);

/// Starts a daemon process (or, in tests, an in-process server). It returns once the start is
/// under way; the connector then waits for the socket.
pub type SpawnFn = Arc<dyn Fn() -> Result<(), OpError> + Send + Sync>;

/// How a front end reaches the daemon.
#[derive(Clone)]
pub struct Connector {
    paths: Paths,
    spawn: SpawnFn,
    version: String,
    build: u64,
    start_timeout: Duration,
    exit_timeout: Duration,
    /// The shared connection; replaced once it has closed.
    cached: Arc<AsyncMutex<Option<DaemonClient>>>,
}

impl Connector {
    pub fn new(paths: Paths, spawn: SpawnFn) -> Self {
        Self {
            paths,
            spawn,
            version: VERSION.to_string(),
            build: BUILD,
            start_timeout: START_TIMEOUT,
            exit_timeout: DAEMON_EXIT_TIMEOUT,
            cached: Arc::default(),
        }
    }

    /// Speak as another Rail version (tests of the mismatch path).
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Speak as another build of this version (tests of the rebuild path).
    pub fn with_build(mut self, build: u64) -> Self {
        self.build = build;
        self
    }

    pub fn with_start_timeout(mut self, timeout: Duration) -> Self {
        self.start_timeout = timeout;
        self
    }

    /// How long to wait for a silent daemon to release `daemon.lock`.
    pub fn with_exit_timeout(mut self, timeout: Duration) -> Self {
        self.exit_timeout = timeout;
        self
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// One shared connection for this connector (and its clones). Once it has closed (the
    /// daemon stopped or crashed), the next call connects again, starting a daemon if needed.
    pub async fn client(&self) -> Result<DaemonClient, OpError> {
        let mut cached = self.cached.lock().await;
        if let Some(client) = cached.as_ref().filter(|c| !c.is_closed()) {
            return Ok(client.clone());
        }
        let client = self.connect().await?;
        *cached = Some(client.clone());
        Ok(client)
    }

    /// Run operation `O` on the shared connection. If the connection closes under the call,
    /// the call is sent once more on a fresh connection when that is safe (`retry_safe`);
    /// otherwise its error says to try again. An application error returned before the daemon
    /// closes is never misclassified as a dropped connection.
    pub async fn call<O: Operation>(&self, request: &O::Request) -> Result<O::Response, OpError> {
        let client = self.client().await?;
        match client.call_checked::<O>(request).await {
            Err(CallError::Closed(error)) => {
                if !retry_safe(O::NAME) {
                    return Err(
                        error.with_hint("the daemon stopped while handling the request; try again")
                    );
                }
                tracing::info!(
                    op = O::NAME,
                    "the daemon connection closed; reconnecting once"
                );
                self.client().await?.call::<O>(request).await
            }
            Err(CallError::App(error)) => Err(error),
            Ok(answer) => Ok(answer),
        }
    }

    /// A fresh connection to a daemon of this Rail version, starting one if needed. Only a
    /// daemon older than this client is asked to stop and replaced; a newer one means Rail was
    /// upgraded under this long-lived program, which then refuses rather than stopping its
    /// successor (no ping-pong). A daemon whose version cannot be ordered is refused and left
    /// alone. A daemon that works on other directories (another `RAIL_*_DIR` setting sharing
    /// this runtime directory) is refused, and left alone. One that does not say which
    /// directories it uses (older than the field) is replaced when it is older, and otherwise
    /// refused like a mismatch.
    pub async fn connect(&self) -> Result<DaemonClient, OpError> {
        for _ in 0..2 {
            let client = self.connect_or_start().await?;
            let known = says_dirs(client.daemon());
            if known {
                self.check_dirs(client.daemon())?;
            }
            match self.age(client.daemon()) {
                DaemonAge::Same if known => return Ok(client),
                DaemonAge::Same => {
                    return Err(self.dirs_mismatch(
                        "the daemon did not say which directories it uses".to_string(),
                    ));
                }
                DaemonAge::Newer => {
                    return Err(self.newer_error(client.daemon()));
                }
                DaemonAge::Unordered => return Err(unordered_error()),
                DaemonAge::Older => {}
            }
            tracing::info!(
                theirs = %client.daemon().version,
                ours = %self.version,
                their_build = ?client.daemon().build,
                our_build = self.build,
                "replacing an older daemon"
            );
            self.stop(client).await?;
        }
        Err(OpError::new(
            ErrorCode::Daemon,
            ErrorClass::Permanent,
            "the daemon kept answering with another Rail version",
        )
        .with_hint("run `rail daemon stop`, then try again"))
    }

    /// A connection to the daemon if one is running; never starts one.
    pub async fn connect_existing(&self) -> Result<Option<DaemonClient>, OpError> {
        self.try_connect().await
    }

    /// Ask `client`'s daemon to stop and wait until both its socket stops answering and
    /// `daemon.lock` is released (so a successor or service manager can start immediately).
    /// The exit timeout covers the request as well as the wait: a daemon that never answers
    /// the request cannot hold the caller longer than one that never exits.
    pub async fn stop(&self, client: DaemonClient) -> Result<(), OpError> {
        let deadline = tokio::time::Instant::now() + self.exit_timeout;
        // The daemon may close the connection before it answers, or not answer in time;
        // either way the wait below says whether it stopped.
        let request = DaemonStopRequest {};
        let _ = tokio::time::timeout_at(deadline, client.call::<DaemonStop>(&request)).await;
        drop(client);
        let runtime = self.paths.runtime_dir.clone();
        let lock_path = self.paths.daemon_lock_file();
        let lock_file = tokio::task::spawn_blocking(move || open_lock_file(&runtime, &lock_path))
            .await
            .map_err(|e| OpError::internal(format!("lock task failed: {e}")))?
            .map_err(|e| exit_io_error(&e))?;
        while tokio::time::Instant::now() < deadline {
            if !socket_answers(&self.paths.socket_file()).await && try_take_lock(&lock_file)? {
                return Ok(());
            }
            tokio::time::sleep(POLL).await;
        }
        Err(OpError::new(
            ErrorCode::Daemon,
            ErrorClass::Transient,
            format!("the daemon did not stop within {:?}", self.exit_timeout),
        ))
    }

    /// Refuse a daemon whose config, data or state directory is not this client's. Both sides
    /// are compared after resolving symlinks (`canonical_dir`, here in the client), so two
    /// spellings of one directory match. The paths go into `detail` as each side spelled them:
    /// they come from the daemon, not from Rail's own words.
    fn check_dirs(&self, hello: &HelloResponse) -> Result<(), OpError> {
        let ours = [
            &self.paths.config_dir,
            &self.paths.data_dir,
            &self.paths.state_dir,
        ];
        let theirs = [&hello.config_dir, &hello.data_dir, &hello.state_dir];
        let same = ours
            .iter()
            .zip(theirs.iter())
            .all(|(ours, theirs)| canonical_dir(ours) == canonical_dir(theirs));
        if same {
            return Ok(());
        }
        Err(self.dirs_mismatch(format!(
            "the daemon uses config {}, data {}, state {}",
            theirs[0].display(),
            theirs[1].display(),
            theirs[2].display()
        )))
    }

    /// The refusal of a daemon whose directories differ from ours or are unknown. What the
    /// daemon said goes into `detail`, next to this command's own directories.
    fn dirs_mismatch(&self, theirs: String) -> OpError {
        OpError::new(
            ErrorCode::Daemon,
            ErrorClass::Permanent,
            "a Rail daemon is already running with different directories",
        )
        .with_detail(format!(
            "{theirs}; this command uses config {}, data {}, state {}",
            self.paths.config_dir.display(),
            self.paths.data_dir.display(),
            self.paths.state_dir.display()
        ))
        .with_hint(
            "stop it with `rail daemon stop` from the shell that started it, or use the same RAIL_* settings",
        )
    }

    /// How the daemon's Rail version (then protocol, then build) compares with this client's.
    fn age(&self, hello: &HelloResponse) -> DaemonAge {
        if hello.protocol == PROTOCOL_VERSION && hello.version == self.version {
            return self.age_by_build(hello);
        }
        let order = version::compare(&hello.version, &self.version)
            .map(|order| order.then(hello.protocol.cmp(&PROTOCOL_VERSION)));
        match order {
            Some(Ordering::Less) => DaemonAge::Older,
            Some(Ordering::Greater) => DaemonAge::Newer,
            // Same version, same protocol, different spelling (build metadata): same Rail
            // as far as the version goes; the build tells a rebuild apart.
            Some(Ordering::Equal) => self.age_by_build(hello),
            None => DaemonAge::Unordered,
        }
    }

    /// Two builds of one version: the earlier one is older. A daemon that sends no build
    /// predates the stamp, so it is older than any build that has one.
    fn age_by_build(&self, hello: &HelloResponse) -> DaemonAge {
        match hello
            .build
            .map_or(Ordering::Less, |theirs| theirs.cmp(&self.build))
        {
            Ordering::Less => DaemonAge::Older,
            Ordering::Equal => DaemonAge::Same,
            Ordering::Greater => DaemonAge::Newer,
        }
    }

    /// The refusal of a daemon newer than this client: Rail was upgraded, or rebuilt under it.
    fn newer_error(&self, hello: &HelloResponse) -> OpError {
        let same_version = hello.protocol == PROTOCOL_VERSION
            && version::compare(&hello.version, &self.version) == Some(Ordering::Equal);
        if same_version {
            return rebuilt_error(&self.version);
        }
        upgraded_error(&hello.version, &self.version)
    }

    async fn connect_or_start(&self) -> Result<DaemonClient, OpError> {
        if let Some(client) = self.try_connect().await? {
            return Ok(client);
        }
        let lock = self.lock().await?;
        if let Some(client) = self.try_connect().await? {
            return Ok(client);
        }
        // Nobody answers, but a daemon that is shutting down still holds `daemon.lock`: let it
        // finish removing its socket before we clear the path and start a successor. One that
        // is merely starting answers soon, and then it is the daemon we want.
        if let Some(client) = self.wait_for_exit_or_answer().await? {
            return Ok(client);
        }
        // No daemon in this runtime directory; one in another may still hold the mail store.
        if let Some(refusal) = self.store_holder(store_in_use).await? {
            return Err(refusal);
        }
        remove_stale_socket(&self.paths.socket_file())?;
        (self.spawn)()?;
        let client = self.wait_for_daemon().await;
        drop(lock);
        client
    }

    /// Wait until no daemon holds `daemon.lock` (`None`: go on and start one) or until the
    /// socket answers (`Some`: a daemon that was only starting). Bounded by the exit timeout.
    async fn wait_for_exit_or_answer(&self) -> Result<Option<DaemonClient>, OpError> {
        let runtime = self.paths.runtime_dir.clone();
        let path = self.paths.daemon_lock_file();
        let file = tokio::task::spawn_blocking(move || open_lock_file(&runtime, &path))
            .await
            .map_err(|e| OpError::internal(format!("lock task failed: {e}")))?
            .map_err(|e| exit_io_error(&e))?;
        let deadline = tokio::time::Instant::now() + self.exit_timeout;
        loop {
            if try_take_lock(&file)? {
                return Ok(None);
            }
            if let Some(client) = self.try_connect().await? {
                return Ok(Some(client));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(exit_timeout_error());
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn try_connect(&self) -> Result<Option<DaemonClient>, OpError> {
        let socket = self.paths.socket_file();
        check_socket_path(&socket)?;
        match UnixStream::connect(&socket).await {
            Ok(stream) => match self.handshake(stream).await? {
                Ok(client) => Ok(Some(client)),
                // A socket that accepts and then hangs up is a daemon on its way out (or a
                // stale listener a forked process briefly held); treat it as absent.
                Err(e) if e.class == ErrorClass::Transient => Ok(None),
                Err(e) => Err(e),
            },
            Err(e) if is_absent(&e) => Ok(None),
            Err(e) => Err(OpError::io(
                ErrorCode::Daemon,
                "connecting to the daemon",
                &e,
            )),
        }
    }

    /// The hello, bounded: a daemon that accepts and never answers must not hang the caller.
    /// The outer error is the timeout; the inner one is the handshake's own failure.
    async fn handshake(
        &self,
        stream: UnixStream,
    ) -> Result<Result<DaemonClient, OpError>, OpError> {
        let hello = DaemonClient::handshake(stream, &self.version);
        tokio::time::timeout(self.start_timeout, hello)
            .await
            .map_err(|_| {
                OpError::new(
                    ErrorCode::Daemon,
                    ErrorClass::Transient,
                    format!(
                        "the daemon did not answer the hello within {:?}",
                        self.start_timeout
                    ),
                )
                .with_hint("run `rail daemon stop`, then try again")
            })
    }

    async fn wait_for_daemon(&self) -> Result<DaemonClient, OpError> {
        let deadline = tokio::time::Instant::now() + self.start_timeout;
        loop {
            if let Some(client) = self.try_connect().await? {
                return Ok(client);
            }
            if tokio::time::Instant::now() >= deadline {
                // The daemon may have lost the mail store to one that started meanwhile in
                // another runtime directory, or to one left over in this one whose socket is
                // gone; its own words went to rail.log only.
                if let Some(refusal) = self.store_holder(store_held_after_start).await? {
                    return Err(refusal);
                }
                return Err(OpError::new(
                    ErrorCode::Daemon,
                    ErrorClass::Transient,
                    format!("the daemon did not start within {:?}", self.start_timeout),
                )
                .with_hint("see rail.log in the state directory"));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// `look` (one of `store_lock`'s two) at this connector's directories, on the blocking pool.
    async fn store_holder(
        &self,
        look: fn(&Paths) -> Option<OpError>,
    ) -> Result<Option<OpError>, OpError> {
        let paths = self.paths.clone();
        tokio::task::spawn_blocking(move || look(&paths))
            .await
            .map_err(|e| OpError::internal(format!("lock task failed: {e}")))
    }

    /// The start lock, held until dropped. Taken on the blocking pool: `flock` blocks.
    async fn lock(&self) -> Result<File, OpError> {
        let dir = self.paths.runtime_dir.clone();
        let path = self.paths.lock_file();
        tokio::task::spawn_blocking(move || lock_file(&dir, &path))
            .await
            .map_err(|e| OpError::internal(format!("lock task failed: {e}")))?
            .map_err(|e| OpError::io(ErrorCode::Daemon, "locking the daemon start", &e))
    }
}

/// The running daemon's Rail version relative to this client's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaemonAge {
    Older,
    Same,
    Newer,
    /// One of the two versions does not parse; which is newer is unknown.
    Unordered,
}

/// A client older than the running daemon: Rail was upgraded while this program ran. Only the
/// daemon's `MAJOR.MINOR.PATCH` is quoted, and only after it parsed: build metadata is
/// unchecked text from another process.
fn upgraded_error(daemon_version: &str, ours: &str) -> OpError {
    let theirs =
        super::version::core(daemon_version).unwrap_or_else(|| "of an unknown version".to_string());
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        "Rail was upgraded; restart this program",
    )
    .with_hint(format!(
        "the running daemon is Rail {theirs}; this program is Rail {ours}"
    ))
}

/// A client older than the running daemon, both of the same version: Rail was rebuilt while
/// this program ran. Only our own version is quoted.
fn rebuilt_error(ours: &str) -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        "Rail was upgraded; restart this program",
    )
    .with_hint(format!(
        "the running daemon is a newer build of Rail {ours}; restart this program, or run `rail daemon stop` to use this build"
    ))
}

/// Versions that cannot be ordered: refuse and leave the daemon alone.
fn unordered_error() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        "a Rail daemon of another version is running",
    )
    .with_hint("run `rail daemon stop`, then try again")
}

/// False for a daemon too old to name its directories in the hello.
fn says_dirs(hello: &HelloResponse) -> bool {
    [&hello.config_dir, &hello.data_dir, &hello.state_dir]
        .iter()
        .all(|dir| !dir.as_os_str().is_empty())
}

pub(crate) fn open_lock_file(dir: &Path, path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    create_private_dir(dir)?;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
}

fn lock_file(dir: &Path, path: &Path) -> std::io::Result<File> {
    let file = open_lock_file(dir, path)?;
    // By path, to say which `lock` is meant: `file.lock()` resolves to `std::fs::File::lock`
    // (in std since Rust 1.89, so within our MSRV), not to the `fs4` one used everywhere else.
    fs4::FileExt::lock(&file)?;
    Ok(file)
}

fn exit_io_error(error: &std::io::Error) -> OpError {
    OpError::io(ErrorCode::Daemon, "waiting for the daemon to exit", error)
}

fn exit_timeout_error() -> OpError {
    OpError::new(
        ErrorCode::Timeout,
        ErrorClass::Transient,
        "the running daemon did not exit in time",
    )
    .with_hint("run `rail daemon stop`, or end the rail process by hand")
}

/// Try to take `file`'s lock without blocking; true when taken. Dropping `file` releases it.
fn try_take_lock(file: &File) -> Result<bool, OpError> {
    match fs4::FileExt::try_lock(file) {
        Ok(()) => Ok(true),
        Err(fs4::TryLockError::WouldBlock) => Ok(false),
        Err(fs4::TryLockError::Error(e)) => Err(exit_io_error(&e)),
    }
}

/// Block until no daemon holds `daemon_lock` (`Paths::daemon_lock_file`), at most `timeout`:
/// take the lock and let go of it at once. A daemon that is not running holds nothing, so this
/// returns immediately. Blocking; call it from `spawn_blocking`. Running out of time is an
/// `ErrorCode::Timeout` error; failing to open the lock file is an `ErrorCode::Daemon` one.
pub fn wait_for_daemon_exit(daemon_lock: &Path, timeout: Duration) -> Result<(), OpError> {
    let dir = daemon_lock.parent().unwrap_or_else(|| Path::new("."));
    let file = open_lock_file(dir, daemon_lock).map_err(|e| exit_io_error(&e))?;
    let deadline = Instant::now() + timeout;
    loop {
        if try_take_lock(&file)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(exit_timeout_error());
        }
        std::thread::sleep(POLL);
    }
}

/// Nothing listens: no socket file, or a file nobody accepts on.
fn is_absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

pub(crate) async fn socket_answers(socket: &Path) -> bool {
    UnixStream::connect(socket).await.is_ok()
}

/// Remove a socket file nobody listens on.
pub(crate) fn remove_stale_socket(socket: &Path) -> Result<(), OpError> {
    match std::fs::remove_file(socket) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(OpError::io(
            ErrorCode::Daemon,
            "removing a stale socket",
            &e,
        )),
    }
}

/// Unix socket paths have a small fixed limit; say so instead of failing obscurely.
pub(crate) fn check_socket_path(socket: &Path) -> Result<(), OpError> {
    if socket.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(OpError::new(
            ErrorCode::Daemon,
            ErrorClass::Permanent,
            format!(
                "the socket path {} is too long for a Unix socket",
                socket.display()
            ),
        )
        .with_hint("set RAIL_RUNTIME_DIR to a shorter directory"));
    }
    Ok(())
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;

    /// Parked item 1: a daemon's build metadata is unchecked text from another process.
    #[test]
    fn the_upgrade_hint_shows_only_the_version_core() {
        let error = upgraded_error("9.9.9+\u{1b}]52;c;ZXZpbA==\u{7}", "0.1.0");
        assert_eq!(
            error.hint.as_deref(),
            Some("the running daemon is Rail 9.9.9; this program is Rail 0.1.0")
        );
        let unknown = upgraded_error("\u{1b}[2J", "0.1.0");
        assert_eq!(
            unknown.hint.as_deref(),
            Some("the running daemon is Rail of an unknown version; this program is Rail 0.1.0")
        );
    }
}
