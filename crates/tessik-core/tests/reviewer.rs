//! Integration tests for the pure Special Circumstances provider-conflict
//! decision (TES-85): the reviewed Drone's active provider must differ from
//! the Special Circumstances provider.

use tessik_contract::Provider;
use tessik_core::{ReviewerProviderConflict, reviewer_provider_conflict};

fn conflict(provider: Provider) -> ReviewerProviderConflict {
    ReviewerProviderConflict { provider }
}

const ALL_PROVIDERS: [Provider; 3] = [Provider::Deepseek, Provider::Zai, Provider::LocalJev];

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
fn conflict_is_a_typed_error_with_human_readable_display() {
    let error: Box<dyn std::error::Error> = Box::new(conflict(Provider::Zai));
    let rendered = error.to_string();
    assert!(
        !rendered.is_empty(),
        "conflict must render a human-readable message"
    );
    assert!(
        !ReviewerProviderConflict {
            provider: Provider::Zai
        }
        .to_string()
        .is_empty()
    );
}

#[test]
fn decision_is_pure_and_does_not_mutate_any_state() {
    // The decision takes only explicit provider values: no DB, Session, or
    // ambient state participates. Repeated calls yield identical outcomes.
    for _ in 0..3 {
        assert_eq!(
            reviewer_provider_conflict(Provider::Deepseek, Provider::Zai),
            Ok(())
        );
        assert_eq!(
            reviewer_provider_conflict(Provider::Zai, Provider::Zai),
            Err(conflict(Provider::Zai))
        );
        assert_eq!(
            reviewer_provider_conflict(Provider::LocalJev, Provider::LocalJev),
            Err(conflict(Provider::LocalJev))
        );
    }
}
