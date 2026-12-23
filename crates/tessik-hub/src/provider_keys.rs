//! Provider key verification transport seam and real HTTPS client
//! (ADR 0005, 0011).
//!
//! The seam takes a pure [`VerificationRequest`] built by `tessik-core` and
//! returns the observed HTTP status or a typed transport failure. The real
//! client performs one minimal blocking GET with certificate validation on,
//! redirects refused, ambient proxy override disabled, a bounded request
//! timeout, and a bounded response-body discard. The key appears only in the
//! auth header derived from the request.

use std::io::{ErrorKind, Read};

use tessik_core::{VerificationRequest, VerificationTransportFailure};

/// Injected verification transport used behind `spawn_blocking`.
pub trait ProviderKeyVerificationTransport: Send + Sync {
    /// Execute one verification request, returning the HTTP status code or a
    /// typed transport failure. Never logs the request URL, headers, or key.
    fn verify(&self, request: &VerificationRequest) -> Result<u16, VerificationTransportFailure>;
}

/// Real HTTPS verification transport backed by a rustls-validating blocking
/// HTTP client.
///
/// The blocking client is built inside [`Self::verify`], which callers run on
/// a blocking worker thread. `reqwest::blocking` owns an internal runtime and
/// must not be constructed or dropped inside an async context.
#[derive(Default)]
pub struct HttpsVerificationTransport;

impl HttpsVerificationTransport {
    /// Construct the real transport with redirects refused and proxy override
    /// disabled per verification request.
    pub fn new() -> Self {
        Self
    }
}

impl ProviderKeyVerificationTransport for HttpsVerificationTransport {
    fn verify(&self, request: &VerificationRequest) -> Result<u16, VerificationTransportFailure> {
        let redirect_policy = if request.follows_redirects() {
            reqwest::redirect::Policy::default()
        } else {
            reqwest::redirect::Policy::none()
        };
        let mut client_builder = reqwest::blocking::Client::builder().redirect(redirect_policy);
        if !request.uses_proxy_override() {
            client_builder = client_builder.no_proxy();
        }
        if !request.validates_certificates() {
            client_builder = client_builder.danger_accept_invalid_certs(true);
        }
        let client = client_builder
            .build()
            .map_err(|_| VerificationTransportFailure::Other)?;
        let method = reqwest::Method::from_bytes(request.method().as_bytes())
            .map_err(|_| VerificationTransportFailure::Other)?;
        let mut builder = client
            .request(method, request.url())
            .timeout(request.timeout());
        let (auth_name, auth_value) = request.auth_header();
        let auth_name = reqwest::header::HeaderName::from_bytes(auth_name.as_bytes())
            .map_err(|_| VerificationTransportFailure::Other)?;
        let auth_value = reqwest::header::HeaderValue::from_str(auth_value.expose_secret())
            .map_err(|_| VerificationTransportFailure::Other)?;
        builder = builder.header(auth_name, auth_value);
        for &(name, value) in request.non_secret_headers() {
            let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| VerificationTransportFailure::Other)?;
            let header_value = reqwest::header::HeaderValue::from_str(value)
                .map_err(|_| VerificationTransportFailure::Other)?;
            builder = builder.header(header_name, header_value);
        }

        let mut response = builder.send().map_err(map_reqwest_error)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(VerificationTransportFailure::Redirect);
        }

        Ok(complete_verification_response(
            status.as_u16(),
            &mut response,
            request.max_discarded_body_bytes(),
        ))
    }
}

/// Discard at most `cap` body bytes from `reader`.
///
/// Reading stops as soon as the cap is reached, so an oversized body is
/// truncated and never read beyond the cap.
fn discard_body_bounded<R: Read + ?Sized>(reader: &mut R, cap: usize) -> std::io::Result<()> {
    let mut remaining = cap;
    let mut buffer = [0u8; 8 * 1024];
    while remaining > 0 {
        let limit = remaining.min(buffer.len());
        match reader.read(&mut buffer[..limit]) {
            Ok(0) => return Ok(()),
            Ok(read) => remaining -= read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Return the observed HTTP status after a bounded body discard.
///
/// Body size and post-status body read errors never change the observed
/// status classification.
fn complete_verification_response<R: Read + ?Sized>(
    status: u16,
    reader: &mut R,
    cap: usize,
) -> u16 {
    let _ = discard_body_bounded(reader, cap);
    status
}

fn map_reqwest_error(error: reqwest::Error) -> VerificationTransportFailure {
    if error.is_timeout() {
        VerificationTransportFailure::Timeout
    } else if error.is_redirect() {
        VerificationTransportFailure::Redirect
    } else if error.is_connect() {
        VerificationTransportFailure::Network
    } else {
        VerificationTransportFailure::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tessik_contract::ProviderVerification;
    use tessik_core::verification_for_status;

    struct FailingPostStatusReader {
        fail_after: usize,
        bytes_read: usize,
    }

    impl Read for FailingPostStatusReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.bytes_read >= self.fail_after {
                return Err(std::io::Error::other("body read failed"));
            }
            let remaining = self.fail_after - self.bytes_read;
            let count = remaining.min(buf.len());
            buf[..count].fill(b'a');
            self.bytes_read += count;
            Ok(count)
        }
    }

    #[test]
    fn bounded_discard_truncates_oversized_bodies_at_the_cap() {
        let mut reader = Cursor::new(vec![b'x'; 100]);
        discard_body_bounded(&mut reader, 8).expect("bounded discard");
        assert_eq!(reader.position(), 8, "must stop at the cap");
    }

    #[test]
    fn bounded_discard_consumes_short_bodies_and_zero_cap() {
        let mut reader = Cursor::new(b"short".to_vec());
        discard_body_bounded(&mut reader, 32).expect("bounded discard");
        assert_eq!(reader.position(), 5);

        let mut zero = Cursor::new(b"untouched".to_vec());
        discard_body_bounded(&mut zero, 0).expect("zero cap");
        assert_eq!(zero.position(), 0);

        let mut exact = Cursor::new(vec![b'y'; 12]);
        discard_body_bounded(&mut exact, 12).expect("exact cap");
        assert_eq!(exact.position(), 12);
    }

    #[test]
    fn bounded_discard_never_reads_beyond_cap_after_interrupt() {
        struct InterruptThenData<'a> {
            payload: &'a [u8],
            interrupted: bool,
            consumed: usize,
        }
        impl Read for InterruptThenData<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::Error::from(ErrorKind::Interrupted));
                }
                let remaining = self.payload.len() - self.consumed;
                let count = remaining.min(buf.len());
                buf[..count].copy_from_slice(&self.payload[self.consumed..self.consumed + count]);
                self.consumed += count;
                Ok(count)
            }
        }
        let payload = vec![b'z'; 64];
        let mut reader = InterruptThenData {
            payload: &payload,
            interrupted: false,
            consumed: 0,
        };
        discard_body_bounded(&mut reader, 10).expect("interrupted read recovers");
        assert_eq!(reader.consumed, 10);
    }

    #[test]
    fn status_classification_ignores_body_size_and_post_status_errors() {
        let cap = 32;
        for status in [200u16, 204, 401, 403, 429, 500] {
            for body_size in [0usize, 10, cap, cap * 4] {
                let mut reader = Cursor::new(vec![b'a'; body_size]);
                let observed = complete_verification_response(status, &mut reader, cap);
                assert_eq!(observed, status);
                assert_eq!(
                    verification_for_status(observed),
                    if (200..=299).contains(&status) {
                        ProviderVerification::Verified
                    } else if matches!(status, 401 | 403) {
                        ProviderVerification::Rejected
                    } else {
                        ProviderVerification::Unverified
                    },
                    "status {status} with body size {body_size}"
                );
            }

            let mut failing = FailingPostStatusReader {
                fail_after: 4,
                bytes_read: 0,
            };
            let observed = complete_verification_response(status, &mut failing, cap);
            assert_eq!(
                observed, status,
                "post-status body read error must not change status {status}"
            );
        }
    }

    #[test]
    fn real_transport_constructs_and_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<HttpsVerificationTransport>();
        let _transport = HttpsVerificationTransport::new();
    }
}
