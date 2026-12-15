//! The identical public-API probe must compile only for debug plus test-gates artifacts.
use rail_core::splits::classifier::ReqwestTransport;

fn main() {
    if ReqwestTransport::for_loopback_fixture("http://127.0.0.1:9/").is_err() {
        std::process::exit(1);
    }
}
