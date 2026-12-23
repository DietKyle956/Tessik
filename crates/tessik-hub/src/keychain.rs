//! OS-keychain backend for the Hub's keychain seam (ADR 0005, 0011).
//!
//! [`OsKeychain`] wraps a platform credential store from `keyring-core` and
//! implements [`Keychain`] with service [`KEYCHAIN_SERVICE`]. There is no
//! plaintext, file, or in-memory fallback: when no usable platform store is
//! available, every operation fails with [`KeychainError::Unavailable`].
//!
//! All operations are synchronous and may block on OS keychain or D-Bus I/O.
//! Async callers should run them inside `tokio::task::spawn_blocking`.
//!
//! Secret values are passed straight to the store and are never logged or
//! included in error messages.

use std::sync::{Arc, Once};

use keyring_core::{CredentialStore, Entry};
use tessik_core::keychain::{KEYCHAIN_SERVICE, Keychain, KeychainError};
use tessik_core::secret::Secret;

/// Registers the constructed platform store as the `keyring-core` default
/// store at most once.
static DEFAULT_STORE_REGISTERED: Once = Once::new();

/// OS-keychain backend backed by an optional platform credential store.
///
/// A missing platform store (construction failed or the target OS has no
/// supported store) leaves the backend explicitly unavailable.
pub struct OsKeychain {
    store: Option<Arc<CredentialStore>>,
}

impl OsKeychain {
    /// Construct the platform credential store and return a ready backend.
    ///
    /// The constructed store is registered once with
    /// [`keyring_core::set_default_store`] so other `keyring-core` consumers
    /// resolve to the same platform store. If construction fails or the target
    /// OS is unsupported, the returned backend reports unavailable for every
    /// operation.
    pub fn init() -> Self {
        let store = platform_store();
        if let Some(store) = &store {
            DEFAULT_STORE_REGISTERED.call_once(|| {
                keyring_core::set_default_store(Arc::clone(store));
            });
        }
        Self { store }
    }

    /// Return an explicitly unavailable backend.
    ///
    /// Used to exercise unavailable behavior in tests without touching a real
    /// OS keychain.
    pub fn unavailable() -> Self {
        Self { store: None }
    }

    /// Whether a platform credential store was constructed.
    pub fn is_available(&self) -> bool {
        self.store.is_some()
    }

    /// Build the keyring entry for `account`, mapping construction failures
    /// with the operation-specific error.
    fn entry(&self, account: &str, operation: KeychainError) -> Result<Entry, KeychainError> {
        let store = self.store.as_ref().ok_or(KeychainError::Unavailable)?;
        Entry::new_in_store(store, KEYCHAIN_SERVICE, account)
            .map_err(|error| map_error(error, operation))
    }
}

impl Keychain for OsKeychain {
    fn store(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        let entry = self.entry(account, KeychainError::Store)?;
        entry
            .set_password(secret.expose_secret())
            .map_err(|error| map_error(error, KeychainError::Store))
    }

    fn load(&self, account: &str) -> Result<Secret, KeychainError> {
        let entry = self.entry(account, KeychainError::Load)?;
        let password = entry
            .get_password()
            .map_err(|error| map_error(error, KeychainError::Load))?;
        Ok(Secret::new(password))
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        let entry = self.entry(account, KeychainError::Delete)?;
        entry
            .delete_credential()
            .map_err(|error| map_error(error, KeychainError::Delete))
    }
}

/// Map a `keyring-core` error to the core seam.
///
/// Missing storage access, a missing default store, and unsupported stores
/// mean the backend is unavailable; a missing account (`NoEntry`) maps to
/// [`KeychainError::NotFound`]; every other error maps to the original
/// operation's error variant.
fn map_error(error: keyring_core::Error, operation: KeychainError) -> KeychainError {
    match error {
        keyring_core::Error::NoStorageAccess(_)
        | keyring_core::Error::NoDefaultStore
        | keyring_core::Error::NotSupportedByStore(_) => KeychainError::Unavailable,
        keyring_core::Error::NoEntry => KeychainError::NotFound,
        _ => operation,
    }
}

#[cfg(target_os = "macos")]
fn platform_store() -> Option<Arc<CredentialStore>> {
    match apple_native_keyring_store::keychain::Store::new() {
        Ok(store) => {
            let store: Arc<CredentialStore> = store;
            Some(store)
        }
        Err(_) => None,
    }
}

#[cfg(target_os = "windows")]
fn platform_store() -> Option<Arc<CredentialStore>> {
    match windows_native_keyring_store::Store::new() {
        Ok(store) => {
            let store: Arc<CredentialStore> = store;
            Some(store)
        }
        Err(_) => None,
    }
}

#[cfg(target_os = "linux")]
fn platform_store() -> Option<Arc<CredentialStore>> {
    match zbus_secret_service_keyring_store::Store::new() {
        Ok(store) => {
            let store: Arc<CredentialStore> = store;
            Some(store)
        }
        Err(_) => None,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn platform_store() -> Option<Arc<CredentialStore>> {
    None
}

#[cfg(test)]
mod tests {
    use super::{OsKeychain, map_error};
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;

    fn platform_error() -> keyring_core::error::PlatformError {
        Box::new(std::io::Error::other("platform failure"))
    }

    #[test]
    fn unavailable_backend_reports_unavailable() {
        let keychain = OsKeychain::unavailable();
        assert!(!keychain.is_available());

        let secret = Secret::new("sk-unavailable-backend-test");
        assert_eq!(
            keychain.store("deepseek", &secret),
            Err(KeychainError::Unavailable)
        );
        assert_eq!(
            keychain.load("deepseek").err(),
            Some(KeychainError::Unavailable)
        );
        assert_eq!(keychain.delete("deepseek"), Err(KeychainError::Unavailable));
    }

    #[test]
    fn unavailable_errors_map_to_unavailable() {
        let operations = [
            KeychainError::Store,
            KeychainError::Load,
            KeychainError::Delete,
        ];
        for operation in operations {
            assert_eq!(
                map_error(
                    keyring_core::Error::NoStorageAccess(platform_error()),
                    operation,
                ),
                KeychainError::Unavailable
            );
            assert_eq!(
                map_error(keyring_core::Error::NoDefaultStore, operation),
                KeychainError::Unavailable
            );
            assert_eq!(
                map_error(
                    keyring_core::Error::NotSupportedByStore("unsupported".to_string()),
                    operation,
                ),
                KeychainError::Unavailable
            );
        }
    }

    #[test]
    fn other_errors_map_to_operation_error() {
        assert_eq!(
            map_error(
                keyring_core::Error::PlatformFailure(platform_error()),
                KeychainError::Load,
            ),
            KeychainError::Load
        );
        assert_eq!(
            map_error(
                keyring_core::Error::Invalid("service".to_string(), "invalid".to_string()),
                KeychainError::Delete,
            ),
            KeychainError::Delete
        );
        assert_eq!(
            map_error(
                keyring_core::Error::BadEncoding(b"not-utf8".to_vec()),
                KeychainError::Load,
            ),
            KeychainError::Load
        );
    }

    #[test]
    fn no_entry_maps_to_not_found_for_every_operation() {
        for operation in [
            KeychainError::Store,
            KeychainError::Load,
            KeychainError::Delete,
            KeychainError::NotFound,
            KeychainError::Unavailable,
        ] {
            assert_eq!(
                map_error(keyring_core::Error::NoEntry, operation),
                KeychainError::NotFound,
                "NoEntry with {operation:?}"
            );
        }
    }
}
