//! File logging under the state dir. Never logs tokens or message bodies.

use rail_core::paths::Paths;
use tracing::{Level, Metadata};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{FilterFn, filter_fn};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const LOG_FILE: &str = "rail.log";

/// Starts logging to `rail.log` in the state dir. The returned guard must live
/// until exit so buffered lines are flushed. If logging cannot be set up, one
/// warning goes to stderr and the CLI runs without file logs. Never panics.
/// With `mcp` (`rail mcp`), rmcp logs only errors: its warnings about tool arguments that do
/// not parse quote the agent's value, which may be a pasted secret.
pub fn init(paths: &Paths, mcp: bool) -> Option<WorkerGuard> {
    let dir = paths.log_dir();
    match try_init(dir, mcp) {
        Ok(guard) => Some(guard),
        Err(e) => {
            eprintln!(
                "rail: warning: cannot set up logging in {}: {e}; continuing without file logs",
                dir.display()
            );
            None
        }
    }
}

/// Libraries kept at `warn` unless `RUST_LOG` names one of their modules: at debug and trace
/// they log request lines with query strings (Gmail's `q` is the user's search text), headers
/// (the bearer token) and bodies (mail). Rail logs its own requests without those. A more
/// specific target such as `hyper::proto=debug` still lifts the pin, which `docs/security.md`
/// says and warns about.
const PINNED: &[&str] = &[
    "hyper=warn",
    "hyper_util=warn",
    "h2=warn",
    "reqwest=warn",
    "rustls=warn",
];

/// Libraries capped at `warn` with no way round it: at trace async-imap logs every command
/// it sends, `LOGIN` with the password among them, and lettre logs what it writes, `AUTH
/// PLAIN` and the message among it. A password does not expire as an access token does.
const CAPPED: &[&str] = &["async_imap", "imap_proto", "lettre"];

/// Libraries that write nothing at any level: html5ever, the rich reader's HTML parser. At
/// trace it logs the characters it reads and at debug the tags, which is mail text; at warn
/// it logs `foster parenting not implemented` for every token it moves out of a table, which
/// ordinary table mail would fill the log with. None of its lines is Rail's to act on.
const SILENT: &[&str] = &["html5ever", "markup5ever"];

/// `RUST_LOG`, or `info`, with `PINNED` on top; for `rail mcp` also `rmcp=error`.
fn filter(mcp: bool) -> EnvFilter {
    let base = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    pinned(base, mcp)
}

fn pinned(base: EnvFilter, mcp: bool) -> EnvFilter {
    let rmcp = mcp.then_some("rmcp=error");
    PINNED
        .iter()
        .copied()
        .chain(rmcp)
        .filter_map(|directive| directive.parse().ok())
        .fold(base, EnvFilter::add_directive)
}

/// Whether `target` is `krate` itself or a module inside it. `lettre_x` is not `lettre`.
fn within(target: &str, krate: &str) -> bool {
    target
        .strip_prefix(krate)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Whether a line for `target` at `level` may be written at all.
fn allowed(target: &str, level: Level) -> bool {
    let among = |crates: &[&str]| crates.iter().any(|krate| within(target, krate));
    !among(SILENT) && (!among(CAPPED) || level <= Level::WARN)
}

/// The cap as a filter of its own, beside `RUST_LOG`'s. Inside one `EnvFilter` the most
/// specific directive wins, so `RUST_LOG=async_imap::client=trace` would beat an
/// `async_imap=warn` added to it. A line must pass both filters, so nothing in `RUST_LOG`
/// can lift the cap.
fn cap() -> FilterFn<impl Fn(&Metadata<'_>) -> bool> {
    filter_fn(|meta| allowed(meta.target(), *meta.level()))
}

/// The subscriber `init` installs: lines that pass `rust_log` and the cap, written plainly.
fn subscriber<W>(rust_log: EnvFilter, writer: W) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(rust_log)
        .with(cap())
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false),
        )
}

fn try_init(dir: &std::path::Path, mcp: bool) -> Result<WorkerGuard, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let file = RollingFileAppender::builder()
        .rotation(Rotation::NEVER)
        .filename_prefix(LOG_FILE)
        .build(dir)
        .map_err(|e| e.to_string())?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    subscriber(filter(mcp), writer)
        .try_init()
        .map_err(|e| e.to_string())?;
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_returns_none_when_log_file_is_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        std::fs::create_dir_all(paths.log_dir().join(LOG_FILE)).unwrap();
        assert!(init(&paths, false).is_none());
    }

    /// What reaches the log when `lines` runs under `RUST_LOG = rust_log`.
    fn logged(rust_log: &str, mcp: bool, lines: impl FnOnce()) -> String {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = subscriber(pinned(EnvFilter::new(rust_log), mcp), move || {
            writer.clone()
        });
        tracing::subscriber::with_default(subscriber, lines);
        String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
    }

    fn a_login_and_a_send() {
        tracing::trace!(target: "async_imap::client", "LOGIN \"user\" \"hunter2\"");
        tracing::trace!(target: "imap_proto::parser", "hunter2");
        tracing::debug!(target: "lettre::transport::smtp", "AUTH PLAIN AHVzZXIAaHVudGVyMg==");
        tracing::trace!(target: "hyper::proto::h1", "authorization: Bearer hunter2");
        tracing::warn!(target: "async_imap::client", "a warning is kept");
        tracing::info!(target: "rail", "this line is kept");
    }

    #[test]
    fn a_trace_level_login_is_not_written_to_the_log() {
        let log = logged("trace", false, a_login_and_a_send);
        assert!(!log.contains("hunter2"), "{log}");
        assert!(!log.contains("AUTH PLAIN"), "{log}");
        assert!(log.contains("a warning is kept"), "{log}");
        assert!(log.contains("this line is kept"), "{log}");
    }

    /// Second review, must fix 3: a `RUST_LOG` directive more specific than the crate name
    /// used to win over the pin.
    #[test]
    fn a_more_specific_rust_log_target_cannot_lift_the_cap() {
        for rust_log in [
            "async_imap::client=trace",
            "lettre::transport::smtp=trace",
            "info,imap_proto::parser=trace,lettre::transport=debug",
        ] {
            let log = logged(rust_log, false, a_login_and_a_send);
            assert!(!log.contains("hunter2"), "{rust_log}: {log}");
            assert!(!log.contains("AUTH PLAIN"), "{rust_log}: {log}");
        }
        let log = logged("warn,async_imap::client=trace", false, a_login_and_a_send);
        assert!(log.contains("a warning is kept"), "{log}");
        assert!(!log.contains("hunter2"), "{log}");
    }

    /// The HTML parser logs the characters it reads at trace, the tags at debug, and a
    /// warning for every token it foster-parents, which ordinary table mail has many of.
    #[test]
    fn the_html_parser_writes_nothing_to_the_log_at_any_level() {
        let parsing = || {
            tracing::trace!(target: "html5ever::tokenizer", "got characters \"dear Dana\"");
            tracing::debug!(target: "html5ever::tree_builder", "processing dear Dana");
            tracing::trace!(target: "markup5ever::interface", "dear Dana");
            tracing::warn!(target: "html5ever::tree_builder", "foster parenting not implemented");
            tracing::error!(target: "markup5ever", "an error of the parser's");
            tracing::warn!(target: "lettre::transport::smtp", "a mail library's warning is kept");
            tracing::info!(target: "html5ever_like::thing", "another crate");
        };
        for rust_log in ["trace", "info,html5ever::tokenizer=trace,markup5ever=trace"] {
            let log = logged(rust_log, false, parsing);
            assert!(!log.contains("dear Dana"), "{rust_log}: {log}");
            assert!(!log.contains("foster parenting"), "{rust_log}: {log}");
            assert!(!log.contains("the parser's"), "{rust_log}: {log}");
            assert!(log.contains("warning is kept"), "{rust_log}: {log}");
            assert!(log.contains("another crate"), "{rust_log}: {log}");
        }
    }

    /// A crate whose name only starts like a capped one is not capped.
    #[test]
    fn the_cap_matches_whole_crate_names() {
        let log = logged("trace", false, || {
            tracing::trace!(target: "lettre_like::thing", "another crate");
            tracing::trace!(target: "rail::sync", "rail at trace");
        });
        assert!(log.contains("another crate"), "{log}");
        assert!(log.contains("rail at trace"), "{log}");
    }

    #[test]
    fn rail_mcp_logs_only_rmcp_errors() {
        assert!(filter(true).to_string().contains("rmcp=error"));
        assert!(!filter(false).to_string().contains("rmcp"));
        let lines = || {
            tracing::warn!(target: "rmcp::service", "bad argument: pasted-secret");
            tracing::error!(target: "rmcp::service", "an error is kept");
        };
        let log = logged("trace", true, lines);
        assert!(!log.contains("pasted-secret"), "{log}");
        assert!(log.contains("an error is kept"), "{log}");
    }
}
