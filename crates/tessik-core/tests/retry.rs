use tessik_contract::{CutoffKind, ModelRole};
use tessik_core::{
    NETWORK_TRANSIENT_RETRY_DELAY_MS, RecoveryPath, RetryPlan, RetryState, plan_retry,
    recovery_path,
};

fn fresh_state() -> RetryState {
    RetryState {
        automatic_retry_used: false,
        overflow_compact_used: false,
    }
}

#[test]
fn transient_retry_delay_is_two_seconds_and_derives_from_injected_clock() {
    assert_eq!(NETWORK_TRANSIENT_RETRY_DELAY_MS, 2_000);
    assert_eq!(
        plan_retry(
            CutoffKind::NetworkTransient,
            ModelRole::Mind,
            fresh_state(),
            0,
        ),
        RetryPlan::ScheduleTransientRetry { retry_at_ms: 2_000 }
    );
    assert_eq!(
        plan_retry(
            CutoffKind::NetworkTransient,
            ModelRole::Drone,
            fresh_state(),
            1_700_000_000_000,
        ),
        RetryPlan::ScheduleTransientRetry {
            retry_at_ms: 1_700_000_002_000
        }
    );
    assert_eq!(
        plan_retry(
            CutoffKind::NetworkTransient,
            ModelRole::SpecialCircumstances,
            fresh_state(),
            i64::MAX,
        ),
        RetryPlan::ScheduleTransientRetry {
            retry_at_ms: i64::MAX
        }
    );
}

#[test]
fn transient_failure_retries_at_most_once_then_stops_for_recovery() {
    let used = RetryState {
        automatic_retry_used: true,
        overflow_compact_used: false,
    };
    assert_eq!(
        plan_retry(
            CutoffKind::NetworkTransient,
            ModelRole::Mind,
            used,
            1_700_000_000_000,
        ),
        RetryPlan::StopForRecovery {
            kind: CutoffKind::NetworkTransient
        }
    );
    assert_eq!(
        plan_retry(
            CutoffKind::NetworkTransient,
            ModelRole::SpecialCircumstances,
            used,
            0,
        ),
        RetryPlan::StopForRecovery {
            kind: CutoffKind::NetworkTransient
        }
    );
}

#[test]
fn context_overflow_compacts_once_then_stops_for_recovery() {
    assert_eq!(
        plan_retry(
            CutoffKind::ContextOverflow,
            ModelRole::Mind,
            fresh_state(),
            1_700_000_000_000,
        ),
        RetryPlan::CompactThenRetry
    );
    assert_eq!(
        plan_retry(
            CutoffKind::ContextOverflow,
            ModelRole::Drone,
            fresh_state(),
            0,
        ),
        RetryPlan::CompactThenRetry
    );
    assert_eq!(
        plan_retry(
            CutoffKind::ContextOverflow,
            ModelRole::SpecialCircumstances,
            RetryState {
                automatic_retry_used: true,
                overflow_compact_used: false,
            },
            0,
        ),
        RetryPlan::CompactThenRetry
    );
    assert_eq!(
        plan_retry(
            CutoffKind::ContextOverflow,
            ModelRole::Mind,
            RetryState {
                automatic_retry_used: false,
                overflow_compact_used: true,
            },
            0,
        ),
        RetryPlan::StopForRecovery {
            kind: CutoffKind::ContextOverflow
        }
    );
}

#[test]
fn auth_rate_limit_and_unknown_get_zero_automatic_retries() {
    for kind in [
        CutoffKind::AuthMissing,
        CutoffKind::AuthRejected,
        CutoffKind::RateLimited,
        CutoffKind::Unknown,
    ] {
        for role in [
            ModelRole::Mind,
            ModelRole::Drone,
            ModelRole::SpecialCircumstances,
        ] {
            assert_eq!(
                plan_retry(kind, role, fresh_state(), 1_700_000_000_000),
                RetryPlan::StopForRecovery { kind }
            );
        }
    }
}

#[test]
fn sub_mind_never_retries_compacts_or_stalls() {
    for kind in [
        CutoffKind::AuthMissing,
        CutoffKind::AuthRejected,
        CutoffKind::RateLimited,
        CutoffKind::ContextOverflow,
        CutoffKind::NetworkTransient,
        CutoffKind::Unknown,
    ] {
        for state in [
            fresh_state(),
            RetryState {
                automatic_retry_used: true,
                overflow_compact_used: false,
            },
        ] {
            assert_eq!(
                plan_retry(kind, ModelRole::SubMind, state, 1_700_000_000_000),
                RetryPlan::SubMindNoRetry
            );
        }
    }
}

#[test]
fn recovery_path_maps_every_cutoff_kind() {
    assert_eq!(
        recovery_path(CutoffKind::AuthMissing),
        RecoveryPath::OpenProviderSettings
    );
    assert_eq!(
        recovery_path(CutoffKind::AuthRejected),
        RecoveryPath::OpenProviderSettings
    );
    assert_eq!(
        recovery_path(CutoffKind::RateLimited),
        RecoveryPath::RetryTurn
    );
    assert_eq!(
        recovery_path(CutoffKind::ContextOverflow),
        RecoveryPath::StartNewSession
    );
    assert_eq!(
        recovery_path(CutoffKind::NetworkTransient),
        RecoveryPath::RetryTurn
    );
    assert_eq!(recovery_path(CutoffKind::Unknown), RecoveryPath::RetryTurn);
}
