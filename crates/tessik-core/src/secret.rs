//! Secret value wrapper with redacted `Debug` and zeroization on drop
//! (ADR 0005, 0011).
//!
//! A [`Secret`] intentionally implements neither `Serialize`, `Deserialize`,
//! nor `Display`, so secret values cannot leak into contract state, logs, or
//! formatted output. Call [`Secret::expose_secret`] only at the narrow
//! boundary that needs the raw value.

use std::fmt;

use zeroize::Zeroizing;

/// A secret string value that zeroizes its memory on drop.
///
/// `Debug` always renders exactly `Secret([redacted])` and never includes the
/// wrapped value.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wrap a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// Expose the secret value for the narrow boundary that needs it.
    ///
    /// Never log, serialize, or persist the returned reference.
    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::Secret;

    #[test]
    fn debug_redacts_secret_value() {
        let secret = Secret::new("sk-super-secret-value");
        let rendered = format!("{secret:?}");
        assert_eq!(rendered, "Secret([redacted])");
        assert!(!rendered.contains("sk-super-secret-value"));
    }

    #[test]
    fn expose_secret_roundtrips_value() {
        let secret = Secret::new("sk-roundtrip");
        assert_eq!(secret.expose_secret(), "sk-roundtrip");

        let owned = Secret::new(String::from("sk-owned"));
        assert_eq!(owned.expose_secret(), "sk-owned");
    }

    #[test]
    fn clone_preserves_value_and_stays_redacted() {
        let secret = Secret::new("sk-clone-value");
        let cloned = secret.clone();
        assert_eq!(cloned.expose_secret(), "sk-clone-value");
        assert_eq!(format!("{cloned:?}"), "Secret([redacted])");
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
    }
}
