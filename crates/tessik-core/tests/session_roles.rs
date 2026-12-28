use tessik_contract::{ModelRole, ModelRoleOverrides, Provider, RoleAssignment, ThinkingLevel};
use tessik_core::{
    ModelRoleValidationError, RoleChangePlan, SessionTarget, SessionTargetError, plan_role_change,
    resolve_session_target,
};

fn assignment(
    provider: Provider,
    model_id: &str,
    thinking_level: Option<ThinkingLevel>,
) -> RoleAssignment {
    RoleAssignment {
        provider,
        model_id: model_id.to_string(),
        thinking_level,
    }
}

fn target(provider: Provider, model_id: &str, thinking_level: ThinkingLevel) -> SessionTarget {
    SessionTarget {
        provider,
        model_id: model_id.to_string(),
        thinking_level,
    }
}

#[test]
fn default_targets_match_adr_0005() {
    let overrides = ModelRoleOverrides::default();
    assert_eq!(
        resolve_session_target(ModelRole::Mind, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );
    assert_eq!(
        resolve_session_target(ModelRole::Drone, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );
    assert_eq!(
        resolve_session_target(ModelRole::SpecialCircumstances, &overrides),
        Ok(target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High))
    );
}

#[test]
fn sub_mind_resolution_and_conversion_are_refused() {
    let overrides = ModelRoleOverrides::default();
    assert_eq!(
        resolve_session_target(ModelRole::SubMind, &overrides),
        Err(SessionTargetError::SubMindHasNoSession)
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::SubMind,
            &assignment(Provider::LocalJev, "jev-1.14", None)
        ),
        Err(SessionTargetError::SubMindHasNoSession)
    );
}

#[test]
fn from_role_assignment_converts_valid_chat_assignments() {
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::Mind,
            &assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::Low))
        ),
        Ok(target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low))
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::Drone,
            &assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            )
        ),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::SpecialCircumstances,
            &assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::Max))
        ),
        Ok(target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Max))
    );
}

#[test]
fn from_role_assignment_refuses_invalid_and_cross_kind_assignments() {
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::Mind,
            &assignment(Provider::LocalJev, "jev-1.14", Some(ThinkingLevel::High))
        ),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::ChatProviderRequired
        ))
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::Drone,
            &assignment(Provider::Deepseek, "deepseek-v4-flash", None)
        ),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::ThinkingLevelRequired
        ))
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::Mind,
            &assignment(Provider::Deepseek, "", Some(ThinkingLevel::High))
        ),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::EmptyModelId
        ))
    );
    assert_eq!(
        SessionTarget::from_role_assignment(
            ModelRole::SpecialCircumstances,
            &assignment(Provider::Zai, "bad model", Some(ThinkingLevel::High))
        ),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::InvalidModelId
        ))
    );
}

#[test]
fn overrides_change_resolved_target_for_each_role() {
    let overrides = ModelRoleOverrides {
        mind: Some(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::Low),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::Mind, &overrides),
        Ok(target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low))
    );
    assert_eq!(
        resolve_session_target(ModelRole::Drone, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );

    let overrides = ModelRoleOverrides {
        drone: Some(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::Auto),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::Drone, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::Auto
        ))
    );

    let overrides = ModelRoleOverrides {
        special_circumstances: Some(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::Max),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::SpecialCircumstances, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::Max
        ))
    );
    assert_eq!(
        resolve_session_target(ModelRole::Mind, &overrides),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );
}

#[test]
fn clearing_overrides_returns_defaults() {
    let overrides = ModelRoleOverrides {
        mind: Some(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::Low),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_ne!(
        resolve_session_target(ModelRole::Mind, &overrides),
        resolve_session_target(ModelRole::Mind, &ModelRoleOverrides::default())
    );
    assert_eq!(
        resolve_session_target(ModelRole::Mind, &ModelRoleOverrides::default()),
        Ok(target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::High
        ))
    );
}

#[test]
fn sub_mind_refusal_happens_before_override_resolution() {
    let overrides = ModelRoleOverrides {
        mind: Some(assignment(
            Provider::LocalJev,
            "jev-1.14",
            Some(ThinkingLevel::High),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::SubMind, &overrides),
        Err(SessionTargetError::SubMindHasNoSession)
    );
}

#[test]
fn resolve_refuses_invalid_overrides() {
    let overrides = ModelRoleOverrides {
        mind: Some(assignment(
            Provider::LocalJev,
            "jev-1.14",
            Some(ThinkingLevel::High),
        )),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::Mind, &overrides),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::ChatProviderRequired
        ))
    );

    let overrides = ModelRoleOverrides {
        drone: Some(assignment(Provider::Deepseek, "deepseek-v4-flash", None)),
        ..ModelRoleOverrides::default()
    };
    assert_eq!(
        resolve_session_target(ModelRole::Drone, &overrides),
        Err(SessionTargetError::InvalidAssignment(
            ModelRoleValidationError::ThinkingLevelRequired
        ))
    );
}

#[test]
fn error_display_matches_static_message() {
    let sub_mind = SessionTargetError::SubMindHasNoSession;
    assert_eq!(sub_mind.to_string(), "sub_mind has no Session");
    assert_eq!(sub_mind.to_string(), sub_mind.message());

    let invalid = SessionTargetError::InvalidAssignment(ModelRoleValidationError::EmptyModelId);
    assert_eq!(
        invalid.to_string(),
        ModelRoleValidationError::EmptyModelId.message()
    );
    assert_eq!(invalid.to_string(), invalid.message());
}

#[test]
fn plan_role_change_identical_targets_need_no_change() {
    let current = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
    assert_eq!(
        plan_role_change(&current, &current),
        RoleChangePlan::NoChange
    );
}

#[test]
fn plan_role_change_thinking_only_uses_thinking_level() {
    let current = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    assert_eq!(
        plan_role_change(&current, &desired),
        RoleChangePlan::SetThinkingLevel {
            target: desired.clone()
        }
    );
}

#[test]
fn plan_role_change_model_only_uses_set_model() {
    let current = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
    let desired = target(Provider::Deepseek, "deepseek-v4-pro", ThinkingLevel::High);
    assert_eq!(
        plan_role_change(&current, &desired),
        RoleChangePlan::SetModel {
            target: desired.clone()
        }
    );
}

#[test]
fn plan_role_change_same_provider_model_and_thinking_uses_both() {
    let current = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
    let desired = target(Provider::Zai, "glm-5.3-flash", ThinkingLevel::Max);
    assert_eq!(
        plan_role_change(&current, &desired),
        RoleChangePlan::SetModelAndThinking {
            target: desired.clone()
        }
    );
}

#[test]
fn plan_role_change_provider_change_always_uses_respawn() {
    let current = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
    let provider_only = target(Provider::Zai, "deepseek-v4-flash", ThinkingLevel::High);
    assert_eq!(
        plan_role_change(&current, &provider_only),
        RoleChangePlan::RespawnProvider {
            target: provider_only.clone()
        }
    );
    let combined = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);
    assert_eq!(
        plan_role_change(&current, &combined),
        RoleChangePlan::RespawnProvider {
            target: combined.clone()
        }
    );
}

#[test]
fn plan_role_change_returns_the_desired_target_verbatim() {
    let current = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Max);
    match plan_role_change(&current, &desired) {
        RoleChangePlan::SetThinkingLevel { target } => assert_eq!(target, desired),
        other => panic!("expected SetThinkingLevel, got {other:?}"),
    }
}
