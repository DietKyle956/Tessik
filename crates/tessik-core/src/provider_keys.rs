//! Pure provider key custody, verification request policy, and status mapping
//! (ADR 0005, 0011).
//!
//! This module performs no I/O and has no async runtime dependency. The Hub
//! turns [`VerificationRequest`] into one minimal HTTPS GET and maps the
//! observed status or transport failure back through
//! [`verification_for_status`] or [`verification_for_result`].

use std::fmt;
use std::time::Duration;

use tessik_contract::{Provider, ProviderStatus, ProviderVerification};

use crate::egress::{DEEPSEEK_API_ORIGIN, ZAI_API_ORIGIN};
use crate::secret::Secret;

/// Maximum accepted provider key length in bytes.
pub const MAX_PROVIDER_KEY_BYTES: usize = 4096;

/// Timeout for one provider key verification request.
pub const VERIFICATION_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum number of response body bytes the verification transport may
/// discard after seeing the status line and headers.
pub const MAX_DISCARDED_BODY_BYTES: usize = 16 * 1024;

/// Anthropic version header name required by the z.AI Anthropic-compatible API.
pub const ANTHROPIC_VERSION_HEADER: &str = "anthropic-version";

/// Anthropic version value required by the z.AI Anthropic-compatible API.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Verification policy: redirects are never followed.
pub const VERIFICATION_FOLLOWS_REDIRECTS: bool = false;

/// Verification policy: TLS certificates are always validated.
pub const VERIFICATION_VALIDATES_CERTIFICATES: bool = true;

/// Verification policy: no ambient proxy override is used.
pub const VERIFICATION_USES_PROXY_OVERRIDE: bool = false;

const DEEPSEEK_VERIFICATION_PATH: &str = "/models";
const ZAI_VERIFICATION_PATH: &str = "/v1/models";
const AUTH_HEADER_AUTHORIZATION: &str = "authorization";
const AUTH_HEADER_X_API_KEY: &str = "x-api-key";
const BEARER_PREFIX: &str = "Bearer ";

const DEEPSEEK_NON_SECRET_HEADERS: &[(&str, &str)] = &[];
const ZAI_NON_SECRET_HEADERS: &[(&str, &str)] = &[(ANTHROPIC_VERSION_HEADER, ANTHROPIC_VERSION)];

/// Typed provider key validation or request construction failure.
///
/// Messages are payload-free and never include the rejected key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKeyError {
    /// The provider has no V1 provider key account or verification request.
    UnsupportedProvider,
    /// The key is empty or consists only of whitespace.
    EmptyOrWhitespace,
    /// The key contains control characters such as CR, LF, or NUL.
    ControlCharacter,
    /// The key exceeds [`MAX_PROVIDER_KEY_BYTES`].
    TooLarge,
    /// A verification URL is not the exact HTTPS allowlisted URL.
    InvalidOrigin,
}

impl ProviderKeyError {
    /// Human-readable message for this failure; never includes a key value.
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsupportedProvider => {
                "provider key verification is not supported for this provider"
            }
            Self::EmptyOrWhitespace => "provider key must not be empty",
            Self::ControlCharacter => "provider key must not contain control characters",
            Self::TooLarge => "provider key is too large",
            Self::InvalidOrigin => "provider verification origin is not allowlisted",
        }
    }
}

impl fmt::Display for ProviderKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ProviderKeyError {}

/// Chat providers with a V1 keychain account, in projection order, paired
/// with their keychain account names.
///
/// DeepSeek and z.AI use one account each; `local_jev` has no account in V1.
pub const PROVIDER_KEY_ACCOUNTS: [(Provider, &str); 2] =
    [(Provider::Deepseek, "deepseek"), (Provider::Zai, "zai")];

/// Keychain account name for a provider key, or `None` when V1 has no account.
///
/// DeepSeek and z.AI use one account each; `local_jev` has no account in V1.
pub fn provider_key_account(provider: Provider) -> Option<&'static str> {
    PROVIDER_KEY_ACCOUNTS
        .iter()
        .find_map(|&(candidate, account)| (candidate == provider).then_some(account))
}

/// Project the sanitized view status for one provider from keychain presence,
/// keychain availability, and the last stored verification result.
///
/// When the keychain seam is unavailable the entry projects `configured:
/// false` and `verification: unverified`; otherwise `configured` follows
/// keychain presence and the last stored verification result is retained
/// (defaulting to `unverified` when none exists). Snapshot projection and
/// command responses share this helper so they never disagree.
pub fn provider_status_for(
    provider: Provider,
    configured: bool,
    keychain_unavailable: bool,
    stored_verification: ProviderVerification,
) -> ProviderStatus {
    ProviderStatus {
        provider,
        configured: configured && !keychain_unavailable,
        verification: if keychain_unavailable {
            ProviderVerification::Unverified
        } else {
            stored_verification
        },
    }
}

/// Validate a provider key before storage or verification.
///
/// Rejects providers without a V1 provider key account, empty or
/// whitespace-only keys, control characters, and keys longer than
/// [`MAX_PROVIDER_KEY_BYTES`].
pub fn validate_provider_key(provider: Provider, key: &str) -> Result<(), ProviderKeyError> {
    if provider_key_account(provider).is_none() {
        return Err(ProviderKeyError::UnsupportedProvider);
    }
    if key.trim().is_empty() {
        return Err(ProviderKeyError::EmptyOrWhitespace);
    }
    if key.chars().any(char::is_control) {
        return Err(ProviderKeyError::ControlCharacter);
    }
    if key.len() > MAX_PROVIDER_KEY_BYTES {
        return Err(ProviderKeyError::TooLarge);
    }
    Ok(())
}

/// Validate that `url` is the exact HTTPS allowlisted verification URL for
/// `provider`.
///
/// Any other scheme, host, port, path, query, or fragment is refused.
pub fn validate_verification_url(provider: Provider, url: &str) -> Result<(), ProviderKeyError> {
    let expected = match provider {
        Provider::Deepseek => {
            format!("{DEEPSEEK_API_ORIGIN}{DEEPSEEK_VERIFICATION_PATH}")
        }
        Provider::Zai => format!("{ZAI_API_ORIGIN}{ZAI_VERIFICATION_PATH}"),
        _ => return Err(ProviderKeyError::UnsupportedProvider),
    };
    if url.starts_with("https://") && url == expected {
        Ok(())
    } else {
        Err(ProviderKeyError::InvalidOrigin)
    }
}

/// Pure policy for one provider key verification request.
///
/// The key is held in a [`Secret`] and only ever exposed through the auth
/// header value. `Debug` never includes the key. Redirects are not followed,
/// certificates are validated, and no proxy override is used.
pub struct VerificationRequest {
    provider: Provider,
    method: &'static str,
    url: String,
    auth_header_name: &'static str,
    auth_header_prefix: &'static str,
    key: Secret,
    non_secret_headers: &'static [(&'static str, &'static str)],
    timeout: Duration,
    max_discarded_body_bytes: usize,
    follows_redirects: bool,
    validates_certificates: bool,
    uses_proxy_override: bool,
}

impl VerificationRequest {
    /// Build the exact minimal verification request for `provider`.
    ///
    /// Rejects providers without a V1 key account (including `local_jev`),
    /// invalid keys, and any URL outside the exact HTTPS allowlist.
    pub fn new(provider: Provider, key: Secret) -> Result<Self, ProviderKeyError> {
        let (url, auth_header_name, auth_header_prefix, non_secret_headers) = match provider {
            Provider::Deepseek => (
                format!("{DEEPSEEK_API_ORIGIN}{DEEPSEEK_VERIFICATION_PATH}"),
                AUTH_HEADER_AUTHORIZATION,
                BEARER_PREFIX,
                DEEPSEEK_NON_SECRET_HEADERS,
            ),
            Provider::Zai => (
                format!("{ZAI_API_ORIGIN}{ZAI_VERIFICATION_PATH}"),
                AUTH_HEADER_X_API_KEY,
                "",
                ZAI_NON_SECRET_HEADERS,
            ),
            _ => return Err(ProviderKeyError::UnsupportedProvider),
        };
        validate_provider_key(provider, key.expose_secret())?;
        validate_verification_url(provider, &url)?;
        Ok(Self {
            provider,
            method: "GET",
            url,
            auth_header_name,
            auth_header_prefix,
            key,
            non_secret_headers,
            timeout: VERIFICATION_TIMEOUT,
            max_discarded_body_bytes: MAX_DISCARDED_BODY_BYTES,
            follows_redirects: VERIFICATION_FOLLOWS_REDIRECTS,
            validates_certificates: VERIFICATION_VALIDATES_CERTIFICATES,
            uses_proxy_override: VERIFICATION_USES_PROXY_OVERRIDE,
        })
    }

    /// Provider this request verifies.
    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// HTTP method; always `GET`.
    pub fn method(&self) -> &'static str {
        self.method
    }

    /// Exact allowlisted HTTPS verification URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Auth header name carrying the key.
    pub fn auth_header_name(&self) -> &'static str {
        self.auth_header_name
    }

    /// Non-secret auth header value prefix (`Bearer ` for DeepSeek, empty for
    /// z.AI).
    pub fn auth_header_prefix(&self) -> &'static str {
        self.auth_header_prefix
    }

    /// Auth header value containing the prefix and key.
    ///
    /// Wrap and expose only at the transport header boundary; the returned
    /// [`Secret`] zeroizes on drop and redacts its `Debug`.
    pub fn auth_header_value(&self) -> Secret {
        Secret::new(format!(
            "{}{}",
            self.auth_header_prefix,
            self.key.expose_secret()
        ))
    }

    /// Auth header name and value pair for the transport.
    pub fn auth_header(&self) -> (&'static str, Secret) {
        (self.auth_header_name, self.auth_header_value())
    }

    /// Non-secret headers sent alongside the auth header.
    pub fn non_secret_headers(&self) -> &'static [(&'static str, &'static str)] {
        self.non_secret_headers
    }

    /// Request timeout.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Maximum response body bytes the transport discards.
    pub fn max_discarded_body_bytes(&self) -> usize {
        self.max_discarded_body_bytes
    }

    /// Whether the transport follows redirects; always `false`.
    pub fn follows_redirects(&self) -> bool {
        self.follows_redirects
    }

    /// Whether the transport validates TLS certificates; always `true`.
    pub fn validates_certificates(&self) -> bool {
        self.validates_certificates
    }

    /// Whether the transport uses an ambient proxy override; always `false`.
    pub fn uses_proxy_override(&self) -> bool {
        self.uses_proxy_override
    }
}

impl fmt::Debug for VerificationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerificationRequest")
            .field("provider", &self.provider)
            .field("method", &self.method)
            .field("url", &self.url)
            .field("auth_header_name", &self.auth_header_name)
            .field("auth_header_prefix", &self.auth_header_prefix)
            .field("auth_header_value", &"[redacted]")
            .field("non_secret_headers", &self.non_secret_headers)
            .field("timeout", &self.timeout)
            .field("max_discarded_body_bytes", &self.max_discarded_body_bytes)
            .field("follows_redirects", &self.follows_redirects)
            .field("validates_certificates", &self.validates_certificates)
            .field("uses_proxy_override", &self.uses_proxy_override)
            .finish()
    }
}

/// Pure transport failure classification for a failed verification request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationTransportFailure {
    /// Request timed out.
    Timeout,
    /// TLS handshake or certificate validation failed.
    Tls,
    /// DNS resolution failed.
    Dns,
    /// Other network failure.
    Network,
    /// A redirect response was refused.
    Redirect,
    /// Any other transport failure.
    Other,
}

/// Map a verification response status code to sanitized verification state.
///
/// 2xx is verified, 401 and 403 are rejected, and every other status (429,
/// 5xx, 3xx, and anything else) is unverified.
pub fn verification_for_status(status: u16) -> ProviderVerification {
    match status {
        200..=299 => ProviderVerification::Verified,
        401 | 403 => ProviderVerification::Rejected,
        _ => ProviderVerification::Unverified,
    }
}

/// Map any verification transport failure to unverified.
pub fn verification_for_transport_failure(
    _failure: VerificationTransportFailure,
) -> ProviderVerification {
    ProviderVerification::Unverified
}

/// Map a verification result to sanitized verification state.
pub fn verification_for_result(
    result: Result<u16, VerificationTransportFailure>,
) -> ProviderVerification {
    match result {
        Ok(status) => verification_for_status(status),
        Err(failure) => verification_for_transport_failure(failure),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ANTHROPIC_VERSION, ANTHROPIC_VERSION_HEADER, MAX_DISCARDED_BODY_BYTES,
        MAX_PROVIDER_KEY_BYTES, PROVIDER_KEY_ACCOUNTS, ProviderKeyError, VERIFICATION_TIMEOUT,
        VerificationRequest, VerificationTransportFailure, provider_key_account,
        provider_status_for, validate_provider_key, validate_verification_url,
        verification_for_result, verification_for_status, verification_for_transport_failure,
    };
    use crate::secret::Secret;
    use std::time::Duration;
    use tessik_contract::{Provider, ProviderVerification};

    #[test]
    fn account_mapping_is_exact_and_excludes_local_jev() {
        assert_eq!(provider_key_account(Provider::Deepseek), Some("deepseek"));
        assert_eq!(provider_key_account(Provider::Zai), Some("zai"));
        assert_eq!(provider_key_account(Provider::LocalJev), None);
        assert_eq!(
            PROVIDER_KEY_ACCOUNTS,
            [(Provider::Deepseek, "deepseek"), (Provider::Zai, "zai")]
        );
        for (provider, account) in PROVIDER_KEY_ACCOUNTS {
            assert_eq!(provider_key_account(provider), Some(account));
        }
    }

    #[test]
    fn status_projection_retains_stored_verification_unless_keychain_unavailable() {
        use tessik_contract::ProviderStatus;

        assert_eq!(
            provider_status_for(
                Provider::Deepseek,
                true,
                false,
                ProviderVerification::Rejected
            ),
            ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Rejected,
            }
        );
        assert_eq!(
            provider_status_for(Provider::Zai, false, false, ProviderVerification::Rejected),
            ProviderStatus {
                provider: Provider::Zai,
                configured: false,
                verification: ProviderVerification::Rejected,
            }
        );
        for stored in [
            ProviderVerification::Verified,
            ProviderVerification::Rejected,
            ProviderVerification::Unverified,
        ] {
            assert_eq!(
                provider_status_for(Provider::Zai, true, true, stored),
                ProviderStatus {
                    provider: Provider::Zai,
                    configured: false,
                    verification: ProviderVerification::Unverified,
                },
                "unavailable keychain forces unverified for stored {stored:?}"
            );
        }
    }

    #[test]
    fn verification_constants_match_the_contract_literals() {
        assert_eq!(MAX_PROVIDER_KEY_BYTES, 4096);
        assert_eq!(VERIFICATION_TIMEOUT, Duration::from_secs(10));
        assert_eq!(MAX_DISCARDED_BODY_BYTES, 16_384);
        assert_eq!(ANTHROPIC_VERSION_HEADER, "anthropic-version");
        assert_eq!(ANTHROPIC_VERSION, "2023-06-01");
    }

    #[test]
    fn chat_provider_keys_accept_ordinary_values() {
        assert_eq!(
            validate_provider_key(Provider::Deepseek, "sk-deepseek-key"),
            Ok(())
        );
        assert_eq!(validate_provider_key(Provider::Zai, "zai-key-123"), Ok(()));
    }

    #[test]
    fn local_jev_key_is_rejected_as_unsupported() {
        assert_eq!(
            validate_provider_key(Provider::LocalJev, "local-token"),
            Err(ProviderKeyError::UnsupportedProvider)
        );
    }

    #[test]
    fn empty_and_whitespace_only_keys_are_rejected() {
        for key in ["", " ", "   ", "\t", "\n", "\r\n  \t"] {
            assert_eq!(
                validate_provider_key(Provider::Deepseek, key),
                Err(ProviderKeyError::EmptyOrWhitespace),
                "key {key:?} must be rejected"
            );
        }
    }

    #[test]
    fn control_characters_in_keys_are_rejected() {
        for key in [
            "sk-bad\nkey",
            "sk-bad\rkey",
            "sk-bad\0key",
            "sk-bad\tkey",
            "sk-bad\x7fkey",
        ] {
            assert_eq!(
                validate_provider_key(Provider::Zai, key),
                Err(ProviderKeyError::ControlCharacter),
                "key {key:?} must be rejected"
            );
        }
    }

    #[test]
    fn key_size_boundary_is_inclusive_at_4096_bytes() {
        let exact = "a".repeat(4096);
        assert_eq!(validate_provider_key(Provider::Deepseek, &exact), Ok(()));

        let oversized = "a".repeat(4097);
        assert_eq!(
            validate_provider_key(Provider::Deepseek, &oversized),
            Err(ProviderKeyError::TooLarge)
        );
    }

    #[test]
    fn provider_key_error_messages_are_payload_free_and_never_echo_key() {
        let key = "sk-super-secret-value";
        let errors = [
            ProviderKeyError::UnsupportedProvider,
            ProviderKeyError::EmptyOrWhitespace,
            ProviderKeyError::ControlCharacter,
            ProviderKeyError::TooLarge,
            ProviderKeyError::InvalidOrigin,
        ];
        for error in errors {
            let rendered = error.to_string();
            assert!(!rendered.is_empty());
            assert!(!rendered.contains(key));
            assert_eq!(rendered, error.message());
        }
        assert_ne!(
            ProviderKeyError::UnsupportedProvider.to_string(),
            ProviderKeyError::TooLarge.to_string()
        );
    }

    #[test]
    fn verification_urls_are_exact_https_allowlisted_endpoints() {
        assert_eq!(
            validate_verification_url(Provider::Deepseek, "https://api.deepseek.com/models"),
            Ok(())
        );
        assert_eq!(
            validate_verification_url(Provider::Zai, "https://api.z.ai/api/anthropic/v1/models"),
            Ok(())
        );
        for url in [
            "http://api.deepseek.com/models",
            "https://api.deepseek.com.evil.test/models",
            "https://evil.test/models",
            "https://api.deepseek.com:443/models",
            "https://api.deepseek.com/models/",
            "https://api.deepseek.com/models?x=1",
            "https://api.deepseek.com/models#frag",
            "https://api.deepseek.com/v1/models",
        ] {
            assert_eq!(
                validate_verification_url(Provider::Deepseek, url),
                Err(ProviderKeyError::InvalidOrigin),
                "url {url:?} must be rejected"
            );
        }
        assert_eq!(
            validate_verification_url(Provider::Zai, "https://api.deepseek.com/models"),
            Err(ProviderKeyError::InvalidOrigin)
        );
        assert_eq!(
            validate_verification_url(Provider::LocalJev, "https://api.deepseek.com/models"),
            Err(ProviderKeyError::UnsupportedProvider)
        );
    }

    #[test]
    fn deepseek_request_has_exact_url_headers_and_policy() {
        let request =
            VerificationRequest::new(Provider::Deepseek, Secret::new("sk-deepseek-request"))
                .expect("deepseek request");

        assert_eq!(request.provider(), Provider::Deepseek);
        assert_eq!(request.method(), "GET");
        assert_eq!(request.url(), "https://api.deepseek.com/models");
        assert_eq!(request.auth_header_name(), "authorization");
        assert_eq!(request.auth_header_prefix(), "Bearer ");
        assert_eq!(
            request.auth_header_value().expose_secret(),
            "Bearer sk-deepseek-request"
        );
        assert_eq!(request.non_secret_headers(), &[] as &[(&str, &str)]);
        assert_eq!(request.timeout(), Duration::from_secs(10));
        assert_eq!(request.max_discarded_body_bytes(), 16_384);
        assert!(!request.follows_redirects());
        assert!(request.validates_certificates());
        assert!(!request.uses_proxy_override());
    }

    #[test]
    fn zai_request_has_exact_url_headers_and_policy() {
        let request = VerificationRequest::new(Provider::Zai, Secret::new("zai-request-key"))
            .expect("zai request");

        assert_eq!(request.provider(), Provider::Zai);
        assert_eq!(request.method(), "GET");
        assert_eq!(request.url(), "https://api.z.ai/api/anthropic/v1/models");
        assert_eq!(request.auth_header_name(), "x-api-key");
        assert_eq!(request.auth_header_prefix(), "");
        assert_eq!(
            request.auth_header_value().expose_secret(),
            "zai-request-key"
        );
        assert_eq!(
            request.non_secret_headers(),
            &[("anthropic-version", "2023-06-01")]
        );
        assert_eq!(request.timeout(), Duration::from_secs(10));
        assert_eq!(request.max_discarded_body_bytes(), 16_384);
        assert!(!request.follows_redirects());
        assert!(request.validates_certificates());
        assert!(!request.uses_proxy_override());
    }

    #[test]
    fn key_appears_only_in_the_auth_header() {
        let key = "sk-only-in-auth-header";
        let deepseek = VerificationRequest::new(Provider::Deepseek, Secret::new(key))
            .expect("deepseek request");
        let (name, value) = deepseek.auth_header();
        assert_eq!(name, "authorization");
        assert_eq!(value.expose_secret(), format!("Bearer {key}"));
        assert!(
            deepseek
                .non_secret_headers()
                .iter()
                .all(|(_, v)| !v.contains(key))
        );
        assert!(!deepseek.url().contains(key));

        let zai = VerificationRequest::new(Provider::Zai, Secret::new(key)).expect("zai request");
        let (name, value) = zai.auth_header();
        assert_eq!(name, "x-api-key");
        assert_eq!(value.expose_secret(), key);
        assert!(
            zai.non_secret_headers()
                .iter()
                .all(|(_, v)| !v.contains(key))
        );
        assert!(!zai.url().contains(key));
    }

    #[test]
    fn request_debug_redacts_key() {
        let key = "sk-request-debug-secret";
        let request = VerificationRequest::new(Provider::Deepseek, Secret::new(key))
            .expect("deepseek request");
        let rendered = format!("{request:?}");
        assert!(!rendered.contains(key));
        assert!(rendered.contains("[redacted]"));

        let zai = VerificationRequest::new(Provider::Zai, Secret::new(key)).expect("zai request");
        let rendered = format!("{zai:?}");
        assert!(!rendered.contains(key));
        assert!(rendered.contains("[redacted]"));
    }

    #[test]
    fn request_construction_rejects_local_jev_and_invalid_keys() {
        assert_eq!(
            VerificationRequest::new(Provider::LocalJev, Secret::new("tok"))
                .expect_err("local_jev must be rejected"),
            ProviderKeyError::UnsupportedProvider
        );
        assert_eq!(
            VerificationRequest::new(Provider::Deepseek, Secret::new("   "))
                .expect_err("blank key must be rejected"),
            ProviderKeyError::EmptyOrWhitespace
        );
        assert_eq!(
            VerificationRequest::new(Provider::Zai, Secret::new("bad\nkey"))
                .expect_err("control key must be rejected"),
            ProviderKeyError::ControlCharacter
        );
    }

    #[test]
    fn status_mapping_matrix_is_exact() {
        for status in [200u16, 201, 204, 299] {
            assert_eq!(
                verification_for_status(status),
                ProviderVerification::Verified,
                "status {status}"
            );
        }
        for status in [401u16, 403] {
            assert_eq!(
                verification_for_status(status),
                ProviderVerification::Rejected,
                "status {status}"
            );
        }
        for status in [
            0u16, 100, 199, 300, 301, 302, 307, 308, 400, 404, 429, 500, 502, 503, 599,
        ] {
            assert_eq!(
                verification_for_status(status),
                ProviderVerification::Unverified,
                "status {status}"
            );
        }
    }

    #[test]
    fn every_transport_failure_maps_to_unverified() {
        let failures = [
            VerificationTransportFailure::Timeout,
            VerificationTransportFailure::Tls,
            VerificationTransportFailure::Dns,
            VerificationTransportFailure::Network,
            VerificationTransportFailure::Redirect,
            VerificationTransportFailure::Other,
        ];
        for failure in failures {
            assert_eq!(
                verification_for_transport_failure(failure),
                ProviderVerification::Unverified,
                "failure {failure:?}"
            );
            assert_eq!(
                verification_for_result(Err(failure)),
                ProviderVerification::Unverified,
                "result failure {failure:?}"
            );
        }
        assert_eq!(
            verification_for_result(Ok(200)),
            ProviderVerification::Verified
        );
        assert_eq!(
            verification_for_result(Ok(401)),
            ProviderVerification::Rejected
        );
        assert_eq!(
            verification_for_result(Ok(429)),
            ProviderVerification::Unverified
        );
    }
}
