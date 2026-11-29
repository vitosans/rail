//! Compile this against each non-test artifact to validate the external probe harness.
use rail_core::splits::jev::{JevError, ReqwestTransport};

fn main() {
    let constructor: fn() -> Result<ReqwestTransport, JevError> = ReqwestTransport::new;
    if constructor().is_err() {
        std::process::exit(1);
    }
}
