//! Integration tests for the pure Special Circumstances provider-conflict
//! decision (TES-85): the reviewed Drone's active provider must differ from
//! the Special Circumstances provider.

use tessik_contract::Provider;
use tessik_core::{ReviewerProviderConflict, reviewer_provider_conflict};

fn conflict(provider: Provider) -> ReviewerProviderConflict {
    ReviewerProviderConflict { provider }
}

const ALL_PROVIDERS: [Provider; 3] = [Provider::Deepseek, Provider::Zai, Provider::LocalJev];

/// The exact human-readable refusal message mandated for a provider conflict.
const CONFLICT_MESSAGE: &str =
    "special circumstances review requires a provider other than the reviewed Drone's";

#[test]
fn equal_providers_are_refused_with_stable_code_for_every_provider() {
    for provider in ALL_PROVIDERS {
        let result = reviewer_provider_conflict(provider, provider);
        assert_eq!(
            result,
            Err(conflict(provider)),
            "{provider:?} must refuse itself"
        );
        assert_eq!(
            result.unwrap_err().code(),
            "reviewer_provider_conflict",
            "{provider:?} conflict must carry the stable code"
        );
    }
}

#[test]
fn different_provider_pairs_pass() {
    for special_circumstances in ALL_PROVIDERS {
        for reviewed_drone in ALL_PROVIDERS {
            if special_circumstances == reviewed_drone {
                continue;
            }
            assert_eq!(
                reviewer_provider_conflict(special_circumstances, reviewed_drone),
                Ok(()),
                "{special_circumstances:?} vs {reviewed_drone:?} must pass"
            );
        }
    }
}

#[test]
fn conflict_has_exact_stable_code_and_message() {
    let error = conflict(Provider::Zai);
    assert_eq!(
        error.code(),
        "reviewer_provider_conflict",
        "the machine-readable refusal code is stable contract text"
    );
    assert_eq!(error.message(), CONFLICT_MESSAGE);
    assert_eq!(
        error.to_string(),
        CONFLICT_MESSAGE,
        "Display renders the exact message"
    );
    let as_error: Box<dyn std::error::Error> = Box::new(conflict(Provider::Deepseek));
    assert_eq!(
        as_error.to_string(),
        CONFLICT_MESSAGE,
        "the std Error surface renders the exact message"
    );
}
