//! Telling "macOS keeps `op` from the 1Password app's data" apart from "not signed in". `op`
//! reports both with the same words; only its `--debug` output names the settings file it was
//! not permitted to open. macOS charges that read to the process responsible for `op`, which
//! is Rail's daemon, and never asks when launchd started it (issue #324).

use std::time::Duration;

/// How long the one extra `op whoami --debug` may take. The denied case answers in ~50 ms.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The failures worth a second look: `op` saw no session. A dismissed prompt is not one (the
/// app was reached, and asking again would prompt again).
const SIGNED_OUT_MARKERS: [&str; 3] = ["not currently signed in", "not signed in", "op signin"];
const DENIED_MARKER: &str = "operation not permitted";
const APP_MARKER: &str = "1password";

/// Whether `text` (an `op` error, already cleaned) is the "not signed in" answer.
pub(super) fn reads_as_signed_out(text: &str) -> bool {
    let lower = text.to_lowercase();
    SIGNED_OUT_MARKERS.iter().any(|m| lower.contains(m))
}

/// Whether `op --debug`'s stderr says the system refused it a file of the 1Password app.
/// The output is only scanned: it is never stored, logged or returned.
pub(super) fn names_denied_app_data(debug_stderr: &[u8]) -> bool {
    String::from_utf8_lossy(debug_stderr).lines().any(|line| {
        let lower = line.to_lowercase();
        lower.contains(DENIED_MARKER) && lower.contains(APP_MARKER)
    })
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use crate::error::ErrorClass;
    use crate::test_support::FakeOp;

    fn store(cli: OpCli) -> OnePasswordSecretStore {
        OnePasswordSecretStore::new(cli, "Rail".to_string(), ItemIdCache::default())
    }

    fn debug_calls(fake: &FakeOp) -> usize {
        fake.argv()
            .lines()
            .filter(|l| l.contains("--debug"))
            .count()
    }

    #[test]
    fn a_denied_settings_file_is_told_apart_from_signed_out() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        fake.deny_app_data();
        let err = store(fake.cli().with_app_data_probe(true))
            .get_tokens("me@example.com")
            .unwrap_err();
        let SecretError::OnePasswordAppDataDenied(detail) = &err else {
            panic!("{err:?}");
        };
        assert!(detail.contains("not currently signed in"), "{detail}");
        assert_eq!(err.class(), ErrorClass::Permanent);
        let text = err.to_string();
        assert!(text.contains("macOS"), "{text}");
        assert!(text.contains("rail daemon uninstall"), "{text}");
        assert!(text.contains("Full Disk Access"), "{text}");
        assert!(!text.contains("locked or not signed in"), "{text}");
        // One probe, read-only, after the failed call.
        assert_eq!(debug_calls(&fake), 1, "{}", fake.argv());
        assert!(fake.argv().contains("whoami --format json --debug"));
    }

    #[test]
    fn nothing_of_the_debug_output_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        fake.deny_app_data();
        let err = fake.cli().with_app_data_probe(true).whoami().unwrap_err();
        let own = format!("{err} {err:?}");
        let shown = format!("{own} {:?}", crate::ops::OpError::from(err));
        assert!(!shown.contains(FakeOp::DEBUG_SECRET), "{shown}");
        assert!(!shown.contains("Group Containers"), "{shown}");
    }

    /// A write is never run twice: the probe is `whoami`, without the template.
    #[test]
    fn a_denied_write_is_probed_without_its_template() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        let cli = fake.cli().with_app_data_probe(true);
        let secret = Secret::new("client-secret-value");
        fake.deny_app_data();
        let err = store_client_secret(&cli, "Rail", "cid", &secret).unwrap_err();
        assert!(
            matches!(err, SecretError::OnePasswordAppDataDenied(_)),
            "{err:?}"
        );
        let argv = fake.argv();
        assert_eq!(
            argv.lines().filter(|l| l.contains("item create")).count(),
            1
        );
        assert_eq!(debug_calls(&fake), 1, "{argv}");
    }

    #[test]
    fn signed_out_with_the_app_readable_stays_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        fake.lock();
        let err = fake.cli().with_app_data_probe(true).whoami().unwrap_err();
        assert!(matches!(err, SecretError::OnePasswordLocked(_)), "{err:?}");
        assert_eq!(debug_calls(&fake), 1);
    }

    /// Off macOS nothing changes: the same answer as before, and no second `op` call.
    #[test]
    fn without_the_probe_the_error_is_locked_and_op_runs_once() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        fake.deny_app_data();
        let err = fake.cli().with_app_data_probe(false).whoami().unwrap_err();
        assert!(matches!(err, SecretError::OnePasswordLocked(_)), "{err:?}");
        assert_eq!(fake.argv().lines().count(), 1, "{}", fake.argv());
    }

    #[test]
    fn the_probe_is_on_by_default_on_macos_only() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        fake.deny_app_data();
        let err = fake.cli().whoami().unwrap_err();
        assert_eq!(
            matches!(err, SecretError::OnePasswordAppDataDenied(_)),
            cfg!(target_os = "macos"),
            "{err:?}"
        );
    }

    #[test]
    fn a_working_call_and_other_failures_are_never_probed() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeOp::install(tmp.path());
        let cli = fake.cli().with_app_data_probe(true);
        cli.whoami().unwrap();
        let err = cli.run(&["bogus"], None, &[]).unwrap_err();
        assert!(matches!(err, SecretError::OnePassword(_)), "{err:?}");
        assert_eq!(debug_calls(&fake), 0, "{}", fake.argv());
    }

    #[test]
    fn only_a_refused_1password_file_counts() {
        assert!(names_denied_app_data(
            b"DBG x\nDBG open /Users/me/Library/Group Containers/2BUA8C4S2C.com.1password/settings.json: Operation Not Permitted\n"
        ));
        assert!(!names_denied_app_data(
            b"DBG open /tmp/x: operation not permitted\n"
        ));
        assert!(!names_denied_app_data(
            b"DBG operation not permitted\nDBG com.1password\n"
        ));
        assert!(!names_denied_app_data(b""));
        assert!(reads_as_signed_out("You are not currently signed in."));
        assert!(!reads_as_signed_out(
            "authorization prompt dismissed, please try again"
        ));
    }
}
