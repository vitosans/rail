use std::io::{Error as IoError, ErrorKind};

use tokio_rustls::rustls::{CertificateError, Error as TlsError, InvalidMessage};

use super::tls_errors::answered_in_clear;

/// The error tokio-rustls hands over: rustls's own error inside an `InvalidData` I/O error.
fn handshake(error: TlsError) -> IoError {
    IoError::new(ErrorKind::InvalidData, error)
}

/// What lettre does with it: one more error around it, reached through `source()`.
#[derive(Debug)]
struct Wrapped(IoError);

impl std::fmt::Display for Wrapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection error")
    }
}

impl std::error::Error for Wrapped {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn bytes_that_are_no_tls_record_are_a_clear_text_answer() {
    let not_tls = || TlsError::InvalidMessage(InvalidMessage::InvalidContentType);
    assert!(answered_in_clear(&handshake(not_tls())));
    assert!(answered_in_clear(&Wrapped(handshake(not_tls()))));
}

#[test]
fn a_certificate_the_network_or_another_tls_failure_is_not_a_clear_text_answer() {
    for error in [
        TlsError::InvalidCertificate(CertificateError::Expired),
        TlsError::InvalidCertificate(CertificateError::UnknownIssuer),
        TlsError::InvalidCertificate(CertificateError::NotValidForName),
        TlsError::InvalidMessage(InvalidMessage::MessageTooLarge),
        TlsError::AlertReceived(tokio_rustls::rustls::AlertDescription::HandshakeFailure),
        TlsError::PeerIncompatible(tokio_rustls::rustls::PeerIncompatible::NoCipherSuitesInCommon),
        TlsError::DecryptError,
    ] {
        let wrapped = Wrapped(handshake(error.clone()));
        assert!(!answered_in_clear(&wrapped), "{error:?}");
    }
    for kind in [
        ErrorKind::ConnectionRefused,
        ErrorKind::ConnectionReset,
        ErrorKind::UnexpectedEof,
        ErrorKind::TimedOut,
        ErrorKind::NotFound,
        ErrorKind::InvalidData,
    ] {
        assert!(!answered_in_clear(&IoError::from(kind)), "{kind:?}");
        assert!(
            !answered_in_clear(&Wrapped(IoError::from(kind))),
            "{kind:?}"
        );
    }
}
