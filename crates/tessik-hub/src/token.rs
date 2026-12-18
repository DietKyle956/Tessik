//! Bootstrap token generation.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::error::HubError;

/// Generate a 32-byte OS-random token encoded as unpadded base64url (43 chars).
pub fn generate_bootstrap_token() -> Result<String, HubError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|err| HubError::TokenGeneration(format!("random source failed: {err}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_32_random_bytes_base64url_no_pad() {
        let first = generate_bootstrap_token().unwrap();
        let second = generate_bootstrap_token().unwrap();
        assert_eq!(first.len(), 43);
        assert_ne!(first, second);
        assert!(
            first
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        let decoded = URL_SAFE_NO_PAD.decode(&first).unwrap();
        assert_eq!(decoded.len(), 32);
    }
}
