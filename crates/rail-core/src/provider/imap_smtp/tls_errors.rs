//! Reading a failed TLS handshake: was the answer TLS at all?

use std::error::Error;

use tokio_rustls::rustls::{Error as TlsError, InvalidMessage};

/// Whether a TLS handshake failed because the server's first bytes were not a TLS record,
/// which is what a server that speaks clear text first (a greeting, then STARTTLS) sends.
///
/// Only that one failure counts. A certificate that is expired or not trusted, a TLS alert,
/// a version or cipher the two sides do not share, a connection that was refused, reset,
/// closed or timed out: none of them says anything about clear text.
///
/// tokio-rustls reports rustls's error inside a `std::io::Error`, and lettre puts its own
/// error around that, so the whole chain of sources is searched.
pub(super) fn answered_in_clear(error: &(dyn Error + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(current) = next {
        let inner = (current.downcast_ref::<std::io::Error>())
            .and_then(|io| io.get_ref())
            .and_then(|inner| inner.downcast_ref::<TlsError>());
        if let Some(tls) = inner.or_else(|| current.downcast_ref::<TlsError>()) {
            return matches!(
                tls,
                TlsError::InvalidMessage(InvalidMessage::InvalidContentType)
            );
        }
        next = current.source();
    }
    false
}
