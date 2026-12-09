//! Retain and qualify the executable used by the PTY scenarios.

use super::{Terminal, isolate};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Retain the exact qualified executable even if another build replaces Cargo's output.
pub(in super::super) struct GuardedBinary {
    directory: tempfile::TempDir,
    path: PathBuf,
    sha256: String,
}

impl GuardedBinary {
    pub async fn qualify() -> Self {
        let expected = expected_fingerprint();
        let directory = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_BIN_EXE_rail"));
        let source_hash = Terminal::fingerprint(&directory, source).await;
        let path = directory.path().join("rail");
        std::fs::copy(source, &path).expect("retain the built E01 executable");
        let sha256 = Terminal::fingerprint(&directory, &path).await;
        assert_eq!(
            sha256, source_hash,
            "retained artifact matches Cargo output"
        );
        if let Some(expected) = expected {
            assert_eq!(
                sha256, expected,
                "built binary differs from the qualified artifact"
            );
        }

        crate::splits_endpoint_qualification::qualify_guarded_binary(&path).await;
        println!("E01 guarded binary sha256={sha256}");
        Self {
            directory,
            path,
            sha256,
        }
    }

    pub async fn start(&self, dir: &tempfile::TempDir, endpoint: &str) -> Terminal {
        assert_eq!(
            Terminal::fingerprint(&self.directory, &self.path).await,
            self.sha256,
            "scenario uses the qualified executable"
        );
        Terminal::start_command(dir, endpoint, &[self.path.to_str().unwrap()]).await
    }

    pub fn fixture_daemon(&self, dir: &tempfile::TempDir, endpoint: &str) -> Command {
        let mut command = Command::new(&self.path);
        crate::rail_env(&mut command, dir);
        isolate(&mut command, dir, endpoint);
        command
            .args(["daemon", "run"])
            .env("RAIL_TEST_IDLE_SECS", "180");
        command
    }

    pub async fn start_lingering(&self, dir: &tempfile::TempDir, endpoint: &str) -> Terminal {
        assert_eq!(
            Terminal::fingerprint(&self.directory, &self.path).await,
            self.sha256,
            "lingering scenario uses the qualified executable"
        );
        Terminal::start_command(
            dir,
            endpoint,
            &[
                "/usr/bin/env",
                "RAIL_TEST_LINGER_SECS=120",
                self.path.to_str().unwrap(),
            ],
        )
        .await
    }
}

fn expected_fingerprint() -> Option<String> {
    match std::env::var("RAIL_E01_GUARDED_SHA256") {
        Ok(value) => {
            assert!(
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "explicit E01 artifact fingerprint must be SHA256"
            );
            Some(value)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            panic!("explicit E01 artifact fingerprint must be Unicode")
        }
    }
}
