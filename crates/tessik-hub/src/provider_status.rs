//! Sanitized provider key presence and verification projection (ADR 0005,
//! 0011).
//!
//! Shared by the snapshot settings projection and the Hub turn cut-off
//! service so both derive `configured` and keychain availability identically.
//! Key values are only loaded to detect presence; they are never exposed,
//! stored, or logged here.

use std::sync::Arc;

use tessik_contract::{Provider, ProviderStatus, ProviderVerification};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{PROVIDER_KEY_ACCOUNTS, provider_status_for};

use crate::logging::HubLogger;

/// Chat providers in projection order together with their keychain accounts.
pub(crate) const CHAT_PROVIDERS: [(Provider, &str); PROVIDER_KEY_ACCOUNTS.len()] =
    PROVIDER_KEY_ACCOUNTS;
const CHAT_PROVIDER_COUNT: usize = CHAT_PROVIDERS.len();

/// Provider key presence derived from the injected keychain seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeychainPresence {
    pub(crate) present: [bool; CHAT_PROVIDER_COUNT],
    pub(crate) unavailable: bool,
}

impl Default for KeychainPresence {
    fn default() -> Self {
        Self {
            present: [false; CHAT_PROVIDER_COUNT],
            unavailable: false,
        }
    }
}

impl KeychainPresence {
    pub(crate) fn unavailable() -> Self {
        Self {
            present: [false; CHAT_PROVIDER_COUNT],
            unavailable: true,
        }
    }

    pub(crate) fn configured(self, provider: Provider) -> bool {
        if self.unavailable {
            return false;
        }
        CHAT_PROVIDERS
            .iter()
            .position(|&(candidate, _)| candidate == provider)
            .is_some_and(|index| self.present[index])
    }
}

/// Probe keychain presence for the chat providers without blocking the async
/// runtime or touching secret values beyond `load`. Loaded keys are registered
/// with an optional Hub logger so they are redacted from any log line.
pub(crate) fn probe_keychain(
    keychain: &(dyn Keychain + Send + Sync),
    logger: Option<&HubLogger>,
) -> KeychainPresence {
    fn probe(
        keychain: &(dyn Keychain + Send + Sync),
        logger: Option<&HubLogger>,
        account: &str,
    ) -> (bool, bool) {
        match keychain.load(account) {
            Ok(secret) => {
                if let Some(logger) = logger {
                    logger.register_secret(secret);
                }
                (true, false)
            }
            Err(KeychainError::Unavailable) => (false, true),
            Err(_) => (false, false),
        }
    }

    let mut present = [false; CHAT_PROVIDER_COUNT];
    let mut unavailable = false;
    for (index, &(_, account)) in CHAT_PROVIDERS.iter().enumerate() {
        let (found, probe_unavailable) = probe(keychain, logger, account);
        present[index] = found;
        unavailable |= probe_unavailable;
    }
    if unavailable {
        KeychainPresence::unavailable()
    } else {
        KeychainPresence {
            present,
            unavailable: false,
        }
    }
}

/// Probe provider key presence off the async worker threads.
///
/// On Linux the OS keychain backend uses a blocking client that drives its own
/// Tokio runtime; calling it from an async worker panics with a nested-runtime
/// error, and a caught panic would silently project `configured = false`.
pub(crate) async fn keychain_presence(
    keychain: Arc<dyn Keychain + Send + Sync>,
    logger: Option<Arc<HubLogger>>,
) -> KeychainPresence {
    match tokio::task::spawn_blocking(move || probe_keychain(keychain.as_ref(), logger.as_deref()))
        .await
    {
        Ok(presence) => presence,
        Err(_) => KeychainPresence::unavailable(),
    }
}

/// Project sanitized provider status entries from stored settings and
/// keychain presence.
pub(crate) fn project_provider_status(
    raw: Option<&serde_json::Value>,
    presence: KeychainPresence,
) -> Result<Vec<ProviderStatus>, ()> {
    let entries = match raw {
        None => None,
        Some(serde_json::Value::Object(entries)) => Some(entries),
        Some(_) => return Err(()),
    };
    let mut statuses = Vec::with_capacity(CHAT_PROVIDER_COUNT);
    for &(provider, account) in &CHAT_PROVIDERS {
        let stored = match entries.and_then(|entries| entries.get(account)) {
            None => ProviderVerification::Unverified,
            Some(entry) => parse_provider_verification(entry)?,
        };
        statuses.push(provider_status_for(
            provider,
            presence.configured(provider),
            presence.unavailable,
            stored,
        ));
    }
    Ok(statuses)
}

fn parse_provider_verification(entry: &serde_json::Value) -> Result<ProviderVerification, ()> {
    let object = entry.as_object().ok_or(())?;
    match object.get("verification") {
        None | Some(serde_json::Value::Null) => Ok(ProviderVerification::Unverified),
        Some(serde_json::Value::String(verification)) => {
            ProviderVerification::parse(verification).ok_or(())
        }
        Some(_) => Err(()),
    }
}
