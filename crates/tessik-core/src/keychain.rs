//! Keychain seam for OS-keychain secret custody (ADR 0005, 0011).
//!
//! This module is a pure abstraction: it performs no keychain I/O and offers
//! no plaintext file fallback. The Hub wires a real OS keychain backend; tests
//! use a `cfg(test)`-only in-memory backend.

use std::fmt;

use crate::secret::Secret;

/// Keychain service name under which every Tessik account is stored.
pub const KEYCHAIN_SERVICE: &str = "dev.tessik.hub";

/// Typed keychain operation failure with sanitized messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainError {
    /// Storing a secret failed.
    Store,
    /// Loading a secret failed, including a missing account.
    Load,
    /// Deleting a secret failed, including a missing account.
    Delete,
    /// No usable OS keychain backend is available.
    Unavailable,
}

impl KeychainError {
    /// Human-readable message for this failure; never includes secret values.
    pub fn message(self) -> &'static str {
        match self {
            KeychainError::Store => "keychain store failed",
            KeychainError::Load => "keychain load failed",
            KeychainError::Delete => "keychain delete failed",
            KeychainError::Unavailable => "keychain unavailable",
        }
    }
}

impl fmt::Display for KeychainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for KeychainError {}

/// Custody seam for secret storage keyed by account under [`KEYCHAIN_SERVICE`].
pub trait Keychain {
    /// Store or replace the secret for `account`.
    fn store(&self, account: &str, secret: &Secret) -> Result<(), KeychainError>;

    /// Load the secret for `account`.
    fn load(&self, account: &str) -> Result<Secret, KeychainError>;

    /// Delete the secret for `account`.
    fn delete(&self, account: &str) -> Result<(), KeychainError>;
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::{Keychain, KeychainError};
    use crate::secret::Secret;

    /// Test-only in-memory keychain; never compiled into non-test builds.
    #[derive(Default)]
    pub(crate) struct MemoryKeychain {
        entries: RefCell<HashMap<String, Secret>>,
    }

    impl MemoryKeychain {
        pub(crate) fn new() -> Self {
            Self::default()
        }
    }

    impl Keychain for MemoryKeychain {
        fn store(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
            self.entries
                .borrow_mut()
                .insert(account.to_owned(), secret.clone());
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            self.entries
                .borrow()
                .get(account)
                .cloned()
                .ok_or(KeychainError::Load)
        }

        fn delete(&self, account: &str) -> Result<(), KeychainError> {
            self.entries
                .borrow_mut()
                .remove(account)
                .map(|_| ())
                .ok_or(KeychainError::Delete)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::MemoryKeychain;
    use super::{KEYCHAIN_SERVICE, Keychain, KeychainError};
    use crate::secret::Secret;

    fn assert_error_trait<E: std::error::Error + Send + Sync + 'static>() {}

    #[test]
    fn keychain_service_is_exact() {
        assert_eq!(KEYCHAIN_SERVICE, "dev.tessik.hub");
    }

    #[test]
    fn memory_keychain_store_load_delete_roundtrip() {
        let keychain = MemoryKeychain::new();
        let secret = Secret::new("sk-keychain-roundtrip");
        keychain.store("deepseek", &secret).expect("store");
        let loaded = keychain.load("deepseek").expect("load");
        assert_eq!(loaded.expose_secret(), "sk-keychain-roundtrip");
        keychain.delete("deepseek").expect("delete");
        assert!(matches!(
            keychain.load("deepseek"),
            Err(KeychainError::Load)
        ));
    }

    #[test]
    fn missing_account_returns_typed_errors() {
        let keychain = MemoryKeychain::new();
        assert!(matches!(keychain.load("missing"), Err(KeychainError::Load)));
        assert!(matches!(
            keychain.delete("missing"),
            Err(KeychainError::Delete)
        ));
    }

    #[test]
    fn keychain_is_object_safe_and_error_is_std_error() {
        let keychain = MemoryKeychain::new();
        let _: &dyn Keychain = &keychain;
        assert_error_trait::<KeychainError>();
    }

    struct FailingKeychain {
        error: KeychainError,
    }

    impl Keychain for FailingKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Err(self.error)
        }

        fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
            Err(self.error)
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Err(self.error)
        }
    }

    #[test]
    fn failing_backend_surfaces_typed_errors() {
        let secret = Secret::new("sk-never-leaked");

        let unavailable_store = FailingKeychain {
            error: KeychainError::Unavailable,
        };
        assert!(matches!(
            unavailable_store.store("deepseek", &secret),
            Err(KeychainError::Unavailable)
        ));

        let store_failure = FailingKeychain {
            error: KeychainError::Store,
        };
        assert!(matches!(
            store_failure.store("deepseek", &secret),
            Err(KeychainError::Store)
        ));

        let load_failure = FailingKeychain {
            error: KeychainError::Load,
        };
        assert!(matches!(
            load_failure.load("deepseek"),
            Err(KeychainError::Load)
        ));

        let delete_failure = FailingKeychain {
            error: KeychainError::Delete,
        };
        assert!(matches!(
            delete_failure.delete("deepseek"),
            Err(KeychainError::Delete)
        ));

        let unavailable_load = FailingKeychain {
            error: KeychainError::Unavailable,
        };
        assert!(matches!(
            unavailable_load.load("deepseek"),
            Err(KeychainError::Unavailable)
        ));
    }

    #[test]
    fn error_messages_are_sanitized_and_distinct() {
        let errors = [
            KeychainError::Store,
            KeychainError::Load,
            KeychainError::Delete,
            KeychainError::Unavailable,
        ];
        for error in errors {
            let rendered = error.to_string();
            assert!(!rendered.is_empty());
            assert!(!rendered.contains("sk-never-leaked"));
            assert!(!rendered.contains("dev.tessik.hub"));
        }
        assert_ne!(
            KeychainError::Store.to_string(),
            KeychainError::Load.to_string()
        );
        assert_ne!(
            KeychainError::Delete.to_string(),
            KeychainError::Unavailable.to_string()
        );
    }

    #[test]
    fn keychain_seam_has_no_filesystem_or_plaintext_fallback() {
        let source = include_str!("keychain.rs");
        for forbidden in [
            concat!("std", "::fs"),
            concat!("std", "::path"),
            concat!("File", "::"),
            concat!("Open", "Options"),
            concat!("ser", "de"),
        ] {
            assert!(
                !source.contains(forbidden),
                "keychain seam must not reference `{forbidden}`"
            );
        }
    }
}
