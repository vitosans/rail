//! Compile this against each non-test artifact to validate the external probe harness.
use rail_core::splits::classifier::{ClassifierError, ReqwestTransport};

fn main() {
    let constructor: fn() -> Result<ReqwestTransport, ClassifierError> = ReqwestTransport::new;
    if constructor().is_err() {
        std::process::exit(1);
    }
}
