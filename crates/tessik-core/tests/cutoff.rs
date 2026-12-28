use tessik_contract::{
    CutoffKind, ProviderStatus, ProviderVerification, Sequence, SessionTurnFailed,
};
use tessik_core::{
    CutoffFields, OMP_ERROR_AUTH_FAILED, OMP_ERROR_CLASS, OMP_ERROR_CONTEXT_OVERFLOW,
    OMP_ERROR_OAUTH_EXPIRY, OMP_ERROR_TIMEOUT, OMP_ERROR_TRANSIENT, OMP_ERROR_USAGE_LIMIT,
    ProviderKeyState, classify_pre_request_key_state, classify_turn_cutoff, new_turn_cutoff_id,
};
use uuid::Uuid;

fn u53(value: u64) -> Sequence {
    Sequence::try_from(value).expect("value fits in 53 bits")
}

fn available() -> ProviderKeyState {
    ProviderKeyState {
        configured: true,
        keychain_unavailable: false,
        verification: ProviderVerification::Unverified,
    }
}

fn fields(
    stop_reason: &str,
    error_status: Option<u16>,
    error_id: Option<u64>,
    retryable: Option<bool>,
) -> CutoffFields<'_> {
    CutoffFields {
        stop_reason,
        error_status,
        error_id,
        retryable,
    }
}

#[test]
fn omp_error_flag_constants_match_pinned_v18_12_6() {
    assert_eq!(OMP_ERROR_TRANSIENT, 0x0002_0000);
    assert_eq!(OMP_ERROR_TIMEOUT, 0x0004_0000);
    assert_eq!(OMP_ERROR_USAGE_LIMIT, 0x0008_0000);
    assert_eq!(OMP_ERROR_CONTEXT_OVERFLOW, 0x0080_0000);
    assert_eq!(OMP_ERROR_AUTH_FAILED, 0x0100_0000);
    assert_eq!(OMP_ERROR_OAUTH_EXPIRY, 0x4000_0000);
    assert_eq!(OMP_ERROR_CLASS, 0x1000);
}

#[test]
fn pre_request_key_state_classifies_auth_missing_and_auth_rejected() {
    assert_eq!(classify_pre_request_key_state(&available()), None);
    assert_eq!(
        classify_pre_request_key_state(&ProviderKeyState {
            configured: true,
            keychain_unavailable: false,
            verification: ProviderVerification::Verified,
        }),
        None
    );
    assert_eq!(
        classify_pre_request_key_state(&ProviderKeyState {
            configured: false,
            keychain_unavailable: false,
            verification: ProviderVerification::Unverified,
        }),
        Some(CutoffKind::AuthMissing)
    );
    assert_eq!(
        classify_pre_request_key_state(&ProviderKeyState {
            configured: true,
            keychain_unavailable: true,
            verification: ProviderVerification::Verified,
        }),
        Some(CutoffKind::AuthMissing)
    );
    assert_eq!(
        classify_pre_request_key_state(&ProviderKeyState {
            configured: true,
            keychain_unavailable: false,
            verification: ProviderVerification::Rejected,
        }),
        Some(CutoffKind::AuthRejected)
    );
    assert_eq!(
        classify_pre_request_key_state(&ProviderKeyState {
            configured: false,
            keychain_unavailable: true,
            verification: ProviderVerification::Rejected,
        }),
        Some(CutoffKind::AuthMissing)
    );
}

#[test]
fn provider_key_state_projects_provider_status() {
    let status = ProviderStatus {
        provider: tessik_contract::Provider::Deepseek,
        configured: true,
        verification: ProviderVerification::Rejected,
    };
    let key_state = ProviderKeyState::from(&status);
    assert!(key_state.configured);
    assert!(!key_state.keychain_unavailable);
    assert_eq!(key_state.verification, ProviderVerification::Rejected);
}

#[test]
fn aborted_and_length_stop_reasons_are_not_cutoffs() {
    let missing = ProviderKeyState {
        configured: false,
        keychain_unavailable: true,
        verification: ProviderVerification::Rejected,
    };
    let all_flags = OMP_ERROR_AUTH_FAILED
        | OMP_ERROR_OAUTH_EXPIRY
        | OMP_ERROR_USAGE_LIMIT
        | OMP_ERROR_CONTEXT_OVERFLOW
        | OMP_ERROR_TRANSIENT
        | OMP_ERROR_TIMEOUT
        | OMP_ERROR_CLASS;
    for stop_reason in ["aborted", "length"] {
        for key_state in [available(), missing] {
            assert_eq!(
                classify_turn_cutoff(
                    &fields(stop_reason, Some(429), Some(all_flags), Some(true)),
                    &key_state
                ),
                None,
                "{stop_reason} must not classify as a cut-off"
            );
        }
    }
}

#[test]
fn error_status_matrix_classifies_only_documented_statuses() {
    let cases: [(Option<u16>, CutoffKind); 13] = [
        (None, CutoffKind::Unknown),
        (Some(0), CutoffKind::Unknown),
        (Some(100), CutoffKind::Unknown),
        (Some(400), CutoffKind::Unknown),
        (Some(401), CutoffKind::AuthRejected),
        (Some(402), CutoffKind::Unknown),
        (Some(403), CutoffKind::AuthRejected),
        (Some(404), CutoffKind::Unknown),
        (Some(408), CutoffKind::Unknown),
        (Some(429), CutoffKind::RateLimited),
        (Some(500), CutoffKind::Unknown),
        (Some(502), CutoffKind::Unknown),
        (Some(503), CutoffKind::Unknown),
    ];
    for (status, expected) in cases {
        assert_eq!(
            classify_turn_cutoff(&fields("error", status, None, None), &available()),
            Some(expected),
            "errorStatus {status:?}"
        );
    }
}

#[test]
fn semantic_error_id_flags_classify_without_prose() {
    let cases = [
        (OMP_ERROR_AUTH_FAILED, CutoffKind::AuthRejected),
        (OMP_ERROR_OAUTH_EXPIRY, CutoffKind::AuthRejected),
        (OMP_ERROR_USAGE_LIMIT, CutoffKind::RateLimited),
        (OMP_ERROR_CONTEXT_OVERFLOW, CutoffKind::ContextOverflow),
        (OMP_ERROR_TRANSIENT, CutoffKind::NetworkTransient),
        (OMP_ERROR_TIMEOUT, CutoffKind::NetworkTransient),
    ];
    for (error_id, expected) in cases {
        assert_eq!(
            classify_turn_cutoff(&fields("error", None, Some(error_id), None), &available()),
            Some(expected),
            "errorId 0x{error_id:08x}"
        );
        assert_eq!(
            classify_turn_cutoff(
                &fields("error", None, Some(error_id | OMP_ERROR_CLASS), None),
                &available()
            ),
            Some(expected),
            "errorId 0x{error_id:08x} with Class bit"
        );
    }
}

#[test]
fn unclassified_error_ids_fall_back_to_unknown() {
    for error_id in [
        None,
        Some(0),
        Some(OMP_ERROR_CLASS),
        Some(64),
        Some(7),
        Some(700),
    ] {
        assert_eq!(
            classify_turn_cutoff(&fields("error", None, error_id, Some(false)), &available()),
            Some(CutoffKind::Unknown),
            "errorId {error_id:?}"
        );
        assert_eq!(
            classify_turn_cutoff(&fields("error", None, error_id, None), &available()),
            Some(CutoffKind::Unknown),
            "errorId {error_id:?}"
        );
    }
}

#[test]
fn retryable_true_classifies_network_transient_otherwise_falls_back_to_unknown() {
    assert_eq!(
        classify_turn_cutoff(&fields("error", None, None, Some(true)), &available()),
        Some(CutoffKind::NetworkTransient)
    );
    assert_eq!(
        classify_turn_cutoff(&fields("error", None, None, Some(false)), &available()),
        Some(CutoffKind::Unknown)
    );
    assert_eq!(
        classify_turn_cutoff(&fields("error", None, None, None), &available()),
        Some(CutoffKind::Unknown)
    );
}

#[test]
fn missing_key_and_keychain_unavailable_precede_all_error_facts() {
    let failures = [
        fields("error", Some(401), Some(OMP_ERROR_AUTH_FAILED), Some(true)),
        fields("error", Some(429), Some(OMP_ERROR_USAGE_LIMIT), Some(true)),
        fields("error", None, Some(OMP_ERROR_CONTEXT_OVERFLOW), Some(true)),
        fields("error", None, Some(OMP_ERROR_TRANSIENT), Some(true)),
    ];
    let missing = ProviderKeyState {
        configured: false,
        keychain_unavailable: false,
        verification: ProviderVerification::Verified,
    };
    let unavailable = ProviderKeyState {
        configured: true,
        keychain_unavailable: true,
        verification: ProviderVerification::Verified,
    };
    for failure in failures {
        assert_eq!(
            classify_turn_cutoff(&failure, &missing),
            Some(CutoffKind::AuthMissing)
        );
        assert_eq!(
            classify_turn_cutoff(&failure, &unavailable),
            Some(CutoffKind::AuthMissing)
        );
    }
}

#[test]
fn verification_rejection_precedes_error_classification() {
    let rejected = ProviderKeyState {
        configured: true,
        keychain_unavailable: false,
        verification: ProviderVerification::Rejected,
    };
    assert_eq!(
        classify_turn_cutoff(&fields("error", None, None, None), &rejected),
        Some(CutoffKind::AuthRejected)
    );
    assert_eq!(
        classify_turn_cutoff(
            &fields("error", Some(429), Some(OMP_ERROR_USAGE_LIMIT), Some(true)),
            &rejected
        ),
        Some(CutoffKind::AuthRejected)
    );
    assert_eq!(
        classify_turn_cutoff(
            &fields("error", None, Some(OMP_ERROR_CONTEXT_OVERFLOW), None),
            &rejected
        ),
        Some(CutoffKind::AuthRejected)
    );
}

#[test]
fn precedence_orders_auth_rate_context_network_and_unknown() {
    let cases = [
        // auth_rejected beats rate_limited, context_overflow, and transient.
        (
            fields(
                "error",
                Some(429),
                Some(OMP_ERROR_AUTH_FAILED | OMP_ERROR_USAGE_LIMIT),
                Some(true),
            ),
            CutoffKind::AuthRejected,
        ),
        (
            fields(
                "error",
                Some(401),
                Some(OMP_ERROR_OAUTH_EXPIRY | OMP_ERROR_CONTEXT_OVERFLOW),
                None,
            ),
            CutoffKind::AuthRejected,
        ),
        // rate_limited beats context_overflow and transient.
        (
            fields(
                "error",
                None,
                Some(OMP_ERROR_USAGE_LIMIT | OMP_ERROR_CONTEXT_OVERFLOW | OMP_ERROR_TRANSIENT),
                Some(true),
            ),
            CutoffKind::RateLimited,
        ),
        (
            fields("error", Some(429), Some(OMP_ERROR_CONTEXT_OVERFLOW), None),
            CutoffKind::RateLimited,
        ),
        (
            fields("error", Some(429), Some(OMP_ERROR_TRANSIENT), Some(true)),
            CutoffKind::RateLimited,
        ),
        // context_overflow beats network_transient and retryable.
        (
            fields(
                "error",
                None,
                Some(OMP_ERROR_CONTEXT_OVERFLOW | OMP_ERROR_TRANSIENT | OMP_ERROR_TIMEOUT),
                Some(true),
            ),
            CutoffKind::ContextOverflow,
        ),
        (
            fields(
                "error",
                Some(400),
                Some(OMP_ERROR_CONTEXT_OVERFLOW),
                Some(true),
            ),
            CutoffKind::ContextOverflow,
        ),
        // transient flags and retryable classify network_transient.
        (
            fields(
                "error",
                Some(500),
                Some(OMP_ERROR_TRANSIENT | OMP_ERROR_CLASS),
                None,
            ),
            CutoffKind::NetworkTransient,
        ),
        (
            fields("error", Some(503), None, Some(true)),
            CutoffKind::NetworkTransient,
        ),
        // nothing more specific falls back to unknown.
        (
            fields("error", Some(500), Some(OMP_ERROR_CLASS), Some(false)),
            CutoffKind::Unknown,
        ),
    ];
    for (failure, expected) in cases {
        assert_eq!(
            classify_turn_cutoff(&failure, &available()),
            Some(expected),
            "failure {failure:?}"
        );
    }
}

#[test]
fn error_message_prose_never_changes_classification() {
    let misleading = SessionTurnFailed {
        message_id: Some("0190d8f0-0000-7000-8000-000000000501".to_string()),
        stop_reason: "error".to_string(),
        error_status: Some(400),
        error_id: None,
        retryable: Some(false),
        error_message: Some("401 Unauthorized: API key rejected; rate limit exceeded".to_string()),
    };
    let benign = SessionTurnFailed {
        message_id: misleading.message_id.clone(),
        stop_reason: misleading.stop_reason.clone(),
        error_status: misleading.error_status,
        error_id: misleading.error_id,
        retryable: misleading.retryable,
        error_message: Some("request failed".to_string()),
    };
    let misleading_fields = CutoffFields::from_turn_failed(&misleading);
    let benign_fields = CutoffFields::from_turn_failed(&benign);
    assert_eq!(misleading_fields, benign_fields);
    assert_eq!(
        classify_turn_cutoff(&misleading_fields, &available()),
        Some(CutoffKind::Unknown)
    );
    assert_eq!(
        classify_turn_cutoff(&benign_fields, &available()),
        Some(CutoffKind::Unknown)
    );

    // Typed facts win over prose that names the opposite failure.
    let auth_flag_with_network_prose = SessionTurnFailed {
        message_id: None,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: Some(u53(OMP_ERROR_AUTH_FAILED)),
        retryable: Some(true),
        error_message: Some("temporary network timeout, please retry".to_string()),
    };
    assert_eq!(
        classify_turn_cutoff(
            &CutoffFields::from_turn_failed(&auth_flag_with_network_prose),
            &available()
        ),
        Some(CutoffKind::AuthRejected)
    );
    let transient_flag_with_auth_prose = SessionTurnFailed {
        message_id: None,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: Some(u53(OMP_ERROR_TRANSIENT)),
        retryable: None,
        error_message: Some("invalid API key: authentication rejected".to_string()),
    };
    assert_eq!(
        classify_turn_cutoff(
            &CutoffFields::from_turn_failed(&transient_flag_with_auth_prose),
            &available()
        ),
        Some(CutoffKind::NetworkTransient)
    );
}

#[test]
fn new_turn_cutoff_id_is_lowercase_uuid_v7() {
    let id = new_turn_cutoff_id();
    assert_eq!(id, id.to_ascii_lowercase());
    let parsed = Uuid::parse_str(&id).expect("cutoff id is a UUID");
    assert_eq!(parsed.get_version_num(), 7);
    assert_ne!(new_turn_cutoff_id(), id);
}
