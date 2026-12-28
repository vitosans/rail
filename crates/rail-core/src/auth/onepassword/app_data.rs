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
/// The end of the path of the app's settings file and the system's refusal, as `op --debug`
/// prints them (lower case). Another refused file or socket of 1Password's is not this block.
const DENIED_SETTINGS: &str = "/1password/data/settings/settings.json: operation not permitted";

/// Whether `text` (an `op` error, already cleaned) is the "not signed in" answer.
pub(super) fn reads_as_signed_out(text: &str) -> bool {
    let lower = text.to_lowercase();
    SIGNED_OUT_MARKERS.iter().any(|m| lower.contains(m))
}

/// Whether `op --debug`'s stderr says the system refused it the 1Password app's settings file.
/// The output is only scanned: it is never stored, logged or returned.
pub(super) fn names_denied_app_data(debug_stderr: &[u8]) -> bool {
    String::from_utf8_lossy(debug_stderr)
        .lines()
        .any(|line| line.to_lowercase().contains(DENIED_SETTINGS))
}

#[cfg(test)]
#[path = "app_data_tests.rs"]
mod tests;
