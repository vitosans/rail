//! Endpoint qualification against an actual binary. External artifact selection is explicit.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[path = "splits_endpoint_qualification/context.rs"]
mod context;
#[path = "splits_endpoint_qualification/guards.rs"]
mod guards;
#[path = "splits_endpoint_qualification/process.rs"]
mod process;

#[cfg(debug_assertions)]
pub(crate) use guards::qualify_guarded_binary;

const SECRET: &str = "endpoint-qualification-secret-marker";
const URL_MARKER: &str = "endpoint-private-url-marker";

fn selected_binary() -> PathBuf {
    std::env::var_os("RAIL_ENDPOINT_TEST_BINARY")
        .map_or_else(|| env!("CARGO_BIN_EXE_rail").into(), PathBuf::from)
}

fn command(binary: &Path, dir: &tempfile::TempDir) -> Command {
    let mut command = Command::new(binary);
    super::rail_env(&mut command, dir);
    command
        .env("RAIL_TEST_IDLE_SECS", "60")
        .env("RUST_BACKTRACE", "0");
    command
}

fn override_expected() -> bool {
    match std::env::var("RAIL_ENDPOINT_EXPECT_OVERRIDE").as_deref() {
        Ok("enabled") => true,
        Ok("disabled") => false,
        Err(std::env::VarError::NotPresent)
            if std::env::var_os("RAIL_ENDPOINT_TEST_BINARY").is_none() =>
        {
            cfg!(debug_assertions)
        }
        _ => panic!("external binary selection requires an explicit endpoint guard expectation"),
    }
}

fn proxy_environment(command: &mut Command, proxy: &str) {
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, proxy);
    }
    command.env("NO_PROXY", "").env("no_proxy", "");
}

fn require_authorization(matches: bool) {
    assert!(matches, "fixture authorization mismatch");
}

async fn finish(child: process::Running, limit: Duration) -> process::Output {
    tokio::task::spawn_blocking(move || child.wait(limit))
        .await
        .expect("bounded fixture waiter joins")
}

fn assert_logs_clean(dir: &tempfile::TempDir) {
    let path = dir.path().join("state");
    let files = match std::fs::read_dir(path) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(_) => panic!("read isolated fixture log directory"),
    };
    for (index, entry) in files.enumerate() {
        assert!(index < 128, "isolated log directory stays bounded");
        let entry = entry.expect("read isolated log entry");
        if !entry.file_name().to_string_lossy().contains(".log") {
            continue;
        }
        assert!(
            entry.file_type().expect("fixture log type").is_file(),
            "fixture log is regular"
        );
        let file = std::fs::File::open(entry.path()).expect("open isolated fixture log");
        let mut bytes = Vec::new();
        file.take(256 * 1024 + 1)
            .read_to_end(&mut bytes)
            .expect("read bounded fixture log");
        assert!(bytes.len() <= 256 * 1024, "fixture log stays bounded");
        process::assert_redacted(&bytes, &[SECRET, URL_MARKER]);
    }
}

#[test]
fn split_endpoint_diagnostic_failure_is_redacted() {
    if std::env::var_os("RAIL_ENDPOINT_DIAGNOSTIC_CHILD").is_some() {
        require_authorization("deliberate mismatch" == SECRET);
        return;
    }
    let mut command = Command::new(std::env::current_exe().expect("current test executable"));
    command
        .args([
            "--exact",
            "splits_endpoint_qualification::split_endpoint_diagnostic_failure_is_redacted",
            "--nocapture",
        ])
        .env("RAIL_ENDPOINT_DIAGNOSTIC_CHILD", "1")
        .env("RUST_BACKTRACE", "0");
    let output = process::Running::spawn(command).wait(Duration::from_secs(5));
    output.assert_bounded();
    assert!(
        !output.status.success(),
        "negative diagnostic control must fail"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("fixture authorization mismatch"));
    output.assert_redacted();
}
