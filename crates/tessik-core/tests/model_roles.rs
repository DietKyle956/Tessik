use std::error::Error;

use serde_json::json;
use tessik_contract::{
    ModelRole, ModelRoleAssignments, ModelRoleOverrides, Provider, RoleAssignment, ThinkingLevel,
};
use tessik_core::{
    MAX_MODEL_ID_BYTES, ModelRoleValidationError, default_chat_assignment, default_role_assignment,
    parse_model_role_overrides, repin_role_assignment, resolve_model_roles,
    validate_model_role_overrides, validate_role_assignment, validate_role_override,
    validate_role_override_role,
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

#[test]
fn default_role_assignments_match_adr_0005() {
    assert_eq!(
        default_role_assignment(ModelRole::Mind),
        assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::High)
        )
    );
    assert_eq!(
        default_role_assignment(ModelRole::Drone),
        assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::High)
        )
    );
    assert_eq!(
        default_role_assignment(ModelRole::SpecialCircumstances),
        assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::High))
    );
    assert_eq!(
        default_role_assignment(ModelRole::SubMind),
        assignment(Provider::LocalJev, "jev-1.14", None)
    );
}

#[test]
fn default_chat_assignments_per_provider() {
    assert_eq!(
        default_chat_assignment(Provider::Deepseek),
        Some(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::High)
        ))
    );
    assert_eq!(
        default_chat_assignment(Provider::Zai),
        Some(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::High)
        ))
    );
    assert_eq!(default_chat_assignment(Provider::LocalJev), None);
}

#[test]
fn repin_replaces_chat_role_with_other_providers_default_model() {
    assert_eq!(
        repin_role_assignment(ModelRole::Mind, Provider::Zai),
        Ok(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::High)
        ))
    );
    assert_eq!(
        repin_role_assignment(ModelRole::SpecialCircumstances, Provider::Deepseek),
        Ok(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::High)
        ))
    );
    assert_eq!(
        repin_role_assignment(ModelRole::Drone, Provider::Deepseek),
        Ok(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::High)
        ))
    );
}

#[test]
fn repin_refuses_cross_kind_providers() {
    assert_eq!(
        repin_role_assignment(ModelRole::Mind, Provider::LocalJev),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        repin_role_assignment(ModelRole::Drone, Provider::LocalJev),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        repin_role_assignment(ModelRole::SpecialCircumstances, Provider::LocalJev),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        repin_role_assignment(ModelRole::SubMind, Provider::Deepseek),
        Err(ModelRoleValidationError::SubMindProviderRequired)
    );
    assert_eq!(
        repin_role_assignment(ModelRole::SubMind, Provider::Zai),
        Err(ModelRoleValidationError::SubMindProviderRequired)
    );
}

#[test]
fn repin_sub_mind_to_local_jev_keeps_reserved_model_and_no_thinking() {
    assert_eq!(
        repin_role_assignment(ModelRole::SubMind, Provider::LocalJev),
        Ok(assignment(Provider::LocalJev, "jev-1.14", None))
    );
}

#[test]
fn validate_chat_role_accepts_each_chat_provider_and_required_thinking() {
    for role in [
        ModelRole::Mind,
        ModelRole::Drone,
        ModelRole::SpecialCircumstances,
    ] {
        for provider in [Provider::Deepseek, Provider::Zai] {
            let value = assignment(provider, "model-1", Some(ThinkingLevel::Medium));
            assert_eq!(validate_role_assignment(role, &value), Ok(()));
        }
    }
}

#[test]
fn validate_chat_role_refuses_local_jev_and_missing_thinking() {
    let local_jev = assignment(Provider::LocalJev, "jev-1.14", Some(ThinkingLevel::High));
    assert_eq!(
        validate_role_assignment(ModelRole::Mind, &local_jev),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );

    let no_thinking = assignment(Provider::Deepseek, "deepseek-v4-flash", None);
    assert_eq!(
        validate_role_assignment(ModelRole::Drone, &no_thinking),
        Err(ModelRoleValidationError::ThinkingLevelRequired)
    );
}

#[test]
fn validate_sub_mind_accepts_only_local_jev_without_thinking() {
    let valid = assignment(Provider::LocalJev, "jev-1.14", None);
    assert_eq!(validate_role_assignment(ModelRole::SubMind, &valid), Ok(()));

    let wrong_provider = assignment(Provider::Deepseek, "deepseek-v4-flash", None);
    assert_eq!(
        validate_role_assignment(ModelRole::SubMind, &wrong_provider),
        Err(ModelRoleValidationError::SubMindProviderRequired)
    );

    let with_thinking = assignment(Provider::LocalJev, "jev-1.14", Some(ThinkingLevel::High));
    assert_eq!(
        validate_role_assignment(ModelRole::SubMind, &with_thinking),
        Err(ModelRoleValidationError::ThinkingLevelNotAllowed)
    );
}

#[test]
fn validate_model_id_bounds_and_characters() {
    let empty = assignment(Provider::Deepseek, "", Some(ThinkingLevel::High));
    assert_eq!(
        validate_role_assignment(ModelRole::Mind, &empty),
        Err(ModelRoleValidationError::EmptyModelId)
    );

    let max = "a".repeat(MAX_MODEL_ID_BYTES);
    let at_limit = assignment(Provider::Deepseek, &max, Some(ThinkingLevel::High));
    assert_eq!(validate_role_assignment(ModelRole::Mind, &at_limit), Ok(()));

    let oversized = "a".repeat(MAX_MODEL_ID_BYTES + 1);
    let too_long = assignment(Provider::Deepseek, &oversized, Some(ThinkingLevel::High));
    assert_eq!(
        validate_role_assignment(ModelRole::Mind, &too_long),
        Err(ModelRoleValidationError::OversizedModelId)
    );

    for bad in ["has space", "has\ttab", "has\nnewline", "has\u{0007}bell"] {
        let invalid = assignment(Provider::Deepseek, bad, Some(ThinkingLevel::High));
        assert_eq!(
            validate_role_assignment(ModelRole::Mind, &invalid),
            Err(ModelRoleValidationError::InvalidModelId),
            "expected invalid model id for {bad:?}"
        );
    }
}

#[test]
fn validate_overrides_checks_only_present_roles() {
    assert_eq!(
        validate_model_role_overrides(&ModelRoleOverrides::default()),
        Ok(())
    );

    let valid = ModelRoleOverrides {
        mind: Some(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::High),
        )),
        drone: None,
        special_circumstances: Some(assignment(
            Provider::Deepseek,
            "deepseek-v4-flash",
            Some(ThinkingLevel::Off),
        )),
    };
    assert_eq!(validate_model_role_overrides(&valid), Ok(()));

    let invalid = ModelRoleOverrides {
        mind: Some(assignment(Provider::LocalJev, "jev-1.14", None)),
        drone: None,
        special_circumstances: None,
    };
    assert_eq!(
        validate_model_role_overrides(&invalid),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
}

#[test]
fn resolve_defaults_when_no_overrides() {
    assert_eq!(
        resolve_model_roles(&ModelRoleOverrides::default()),
        Ok(ModelRoleAssignments {
            mind: assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            ),
            drone: assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            ),
            special_circumstances: assignment(
                Provider::Zai,
                "glm-5.3-flashx",
                Some(ThinkingLevel::High),
            ),
        })
    );
}

#[test]
fn resolve_overlays_one_role_and_keeps_others_default() {
    let overrides = ModelRoleOverrides {
        mind: None,
        drone: Some(assignment(
            Provider::Zai,
            "glm-5.3-flashx",
            Some(ThinkingLevel::Medium),
        )),
        special_circumstances: None,
    };

    assert_eq!(
        resolve_model_roles(&overrides),
        Ok(ModelRoleAssignments {
            mind: assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            ),
            drone: assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::Medium)),
            special_circumstances: assignment(
                Provider::Zai,
                "glm-5.3-flashx",
                Some(ThinkingLevel::High),
            ),
        })
    );
}

#[test]
fn resolve_refuses_invalid_overrides() {
    let overrides = ModelRoleOverrides {
        mind: Some(assignment(Provider::Deepseek, "deepseek-v4-flash", None)),
        drone: None,
        special_circumstances: None,
    };
    assert_eq!(
        resolve_model_roles(&overrides),
        Err(ModelRoleValidationError::ThinkingLevelRequired)
    );
}

#[test]
fn parse_none_yields_empty_overrides() {
    assert_eq!(
        parse_model_role_overrides(None),
        Ok(ModelRoleOverrides::default())
    );
}

#[test]
fn parse_accepts_sparse_overrides_and_ignores_unknown_assignment_fields() {
    let raw = json!({
        "mind": {
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "medium",
            "unknownField": true
        },
        "drone": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high"
        }
    });

    assert_eq!(
        parse_model_role_overrides(Some(&raw)),
        Ok(ModelRoleOverrides {
            mind: Some(assignment(
                Provider::Zai,
                "glm-5.3-flashx",
                Some(ThinkingLevel::Medium),
            )),
            drone: Some(assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High),
            )),
            special_circumstances: None,
        })
    );
}

#[test]
fn parse_accepts_special_circumstances_role_key() {
    let raw = json!({
        "special_circumstances": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "low"
        }
    });

    assert_eq!(
        parse_model_role_overrides(Some(&raw)),
        Ok(ModelRoleOverrides {
            mind: None,
            drone: None,
            special_circumstances: Some(assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::Low),
            )),
        })
    );
}

#[test]
fn parse_refuses_unknown_role_key() {
    let raw = json!({
        "reviewer": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&raw)),
        Err(ModelRoleValidationError::UnknownRole)
    );
}

#[test]
fn parse_refuses_sub_mind_override_for_v1() {
    let raw = json!({
        "sub_mind": {
            "provider": "local_jev",
            "modelId": "jev-1.14"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&raw)),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );

    let with_thinking = json!({
        "sub_mind": {
            "provider": "local_jev",
            "modelId": "jev-1.14",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&with_thinking)),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );

    let wrong_provider = json!({
        "sub_mind": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&wrong_provider)),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );
}

#[test]
fn parse_refuses_non_object_raw_and_malformed_assignment() {
    let array = json!([]);
    assert_eq!(
        parse_model_role_overrides(Some(&array)),
        Err(ModelRoleValidationError::MalformedOverrides)
    );

    let null = serde_json::Value::Null;
    assert_eq!(
        parse_model_role_overrides(Some(&null)),
        Err(ModelRoleValidationError::MalformedOverrides)
    );

    let not_object = json!({ "mind": "deepseek/deepseek-v4-flash" });
    assert_eq!(
        parse_model_role_overrides(Some(&not_object)),
        Err(ModelRoleValidationError::MalformedAssignment)
    );
}

#[test]
fn parse_refuses_unknown_or_missing_assignment_fields() {
    let unknown_provider = json!({
        "mind": {
            "provider": "openai",
            "modelId": "gpt-5",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&unknown_provider)),
        Err(ModelRoleValidationError::UnknownProvider)
    );

    let non_string_provider = json!({
        "mind": {
            "provider": 7,
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&non_string_provider)),
        Err(ModelRoleValidationError::UnknownProvider)
    );

    let missing_provider = json!({
        "mind": {
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&missing_provider)),
        Err(ModelRoleValidationError::MissingProvider)
    );

    let missing_model = json!({
        "mind": {
            "provider": "deepseek",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&missing_model)),
        Err(ModelRoleValidationError::MissingModelId)
    );
}

#[test]
fn parse_refuses_invalid_thinking_level_and_model_ids() {
    let bad_level = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "extreme"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&bad_level)),
        Err(ModelRoleValidationError::InvalidThinkingLevel)
    );

    let non_string_level = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": 3
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&non_string_level)),
        Err(ModelRoleValidationError::InvalidThinkingLevel)
    );

    let empty_model = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": "",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&empty_model)),
        Err(ModelRoleValidationError::EmptyModelId)
    );

    let oversized = "a".repeat(MAX_MODEL_ID_BYTES + 1);
    let too_long = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": oversized,
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&too_long)),
        Err(ModelRoleValidationError::OversizedModelId)
    );

    let whitespace = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": "deep seek",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&whitespace)),
        Err(ModelRoleValidationError::InvalidModelId)
    );

    let non_string_model = json!({
        "mind": {
            "provider": "deepseek",
            "modelId": 42,
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&non_string_model)),
        Err(ModelRoleValidationError::InvalidModelId)
    );
}

#[test]
fn parse_refuses_cross_kind_and_missing_thinking_for_chat_roles() {
    let local_jev = json!({
        "mind": {
            "provider": "local_jev",
            "modelId": "jev-1.14",
            "thinkingLevel": "high"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&local_jev)),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );

    let missing_thinking = json!({
        "drone": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash"
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&missing_thinking)),
        Err(ModelRoleValidationError::ThinkingLevelRequired)
    );

    let null_thinking = json!({
        "special_circumstances": {
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": null
        }
    });
    assert_eq!(
        parse_model_role_overrides(Some(&null_thinking)),
        Err(ModelRoleValidationError::ThinkingLevelRequired)
    );
}

#[test]
fn parse_accepts_all_eight_thinking_levels_and_overrides_resolve() {
    let cases = [
        ("off", ThinkingLevel::Off),
        ("minimal", ThinkingLevel::Minimal),
        ("low", ThinkingLevel::Low),
        ("medium", ThinkingLevel::Medium),
        ("high", ThinkingLevel::High),
        ("xhigh", ThinkingLevel::Xhigh),
        ("max", ThinkingLevel::Max),
        ("auto", ThinkingLevel::Auto),
    ];

    for (label, level) in cases {
        let raw = json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": label
            }
        });
        let overrides = parse_model_role_overrides(Some(&raw))
            .unwrap_or_else(|error| panic!("parse {label} failed: {error}"));
        assert_eq!(
            overrides.mind,
            Some(assignment(Provider::Zai, "glm-5.3-flashx", Some(level),)),
            "parsed thinking level {label}"
        );

        let resolved = resolve_model_roles(&overrides)
            .unwrap_or_else(|error| panic!("resolve {label} failed: {error}"));
        assert_eq!(
            resolved.mind,
            assignment(Provider::Zai, "glm-5.3-flashx", Some(level)),
            "resolved thinking level {label}"
        );
        assert_eq!(
            resolved.drone,
            assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            ),
            "drone stays default for {label}"
        );
        assert_eq!(
            resolved.special_circumstances,
            assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::High)),
            "special circumstances stays default for {label}"
        );
    }
}

#[test]
fn error_messages_are_static_and_display_matches() {
    let cases = [
        (ModelRoleValidationError::UnknownRole, "unknown model role"),
        (
            ModelRoleValidationError::UnknownProvider,
            "unknown model provider",
        ),
        (
            ModelRoleValidationError::InvalidThinkingLevel,
            "invalid thinking level",
        ),
        (
            ModelRoleValidationError::EmptyModelId,
            "modelId must not be empty",
        ),
        (
            ModelRoleValidationError::OversizedModelId,
            "modelId must be at most 128 bytes",
        ),
        (
            ModelRoleValidationError::InvalidModelId,
            "modelId must be a string without whitespace or control characters",
        ),
        (
            ModelRoleValidationError::SubMindOverrideForbidden,
            "sub_mind overrides are not supported in V1",
        ),
        (
            ModelRoleValidationError::ChatProviderRequired,
            "chat model roles require provider deepseek or zai",
        ),
        (
            ModelRoleValidationError::SubMindProviderRequired,
            "sub_mind requires provider local_jev",
        ),
        (
            ModelRoleValidationError::ThinkingLevelRequired,
            "chat model roles require a thinking level",
        ),
        (
            ModelRoleValidationError::ThinkingLevelNotAllowed,
            "sub_mind does not accept a thinking level",
        ),
        (
            ModelRoleValidationError::MissingProvider,
            "provider is required",
        ),
        (
            ModelRoleValidationError::MissingModelId,
            "modelId is required",
        ),
        (
            ModelRoleValidationError::MalformedOverrides,
            "model role overrides must be a JSON object of role assignments",
        ),
        (
            ModelRoleValidationError::MalformedAssignment,
            "model role assignment must be a JSON object",
        ),
    ];

    for (error, expected) in cases {
        assert_eq!(error.message(), expected);
        assert_eq!(error.to_string(), expected);
        let as_error: &dyn Error = &error;
        assert_eq!(as_error.to_string(), expected);
    }
}

#[test]
fn validate_role_override_accepts_explicit_assignment() {
    let (role, resolved) = validate_role_override(
        "mind",
        "deepseek",
        Some("deepseek-reasoner"),
        Some("medium"),
    )
    .expect("valid explicit override");
    assert_eq!(role, ModelRole::Mind);
    assert_eq!(
        resolved,
        assignment(
            Provider::Deepseek,
            "deepseek-reasoner",
            Some(ThinkingLevel::Medium)
        )
    );

    let (role, resolved) =
        validate_role_override("drone", "zai", Some("glm-5.3-flashx"), Some("off"))
            .expect("valid explicit zai override");
    assert_eq!(role, ModelRole::Drone);
    assert_eq!(
        resolved,
        assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::Off))
    );

    let (role, resolved) = validate_role_override(
        "special_circumstances",
        "zai",
        Some("glm-5.3-flashx"),
        Some("max"),
    )
    .expect("valid explicit special_circumstances override");
    assert_eq!(role, ModelRole::SpecialCircumstances);
    assert_eq!(
        resolved,
        assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::Max))
    );
}

#[test]
fn validate_role_override_provider_only_repin_uses_defaults_and_high() {
    let chat_roles = [
        ("mind", ModelRole::Mind),
        ("drone", ModelRole::Drone),
        ("special_circumstances", ModelRole::SpecialCircumstances),
    ];
    for (label, expected_role) in chat_roles {
        let (role, deepseek) = validate_role_override(label, "deepseek", None, None)
            .unwrap_or_else(|error| panic!("deepseek repin for {label} failed: {error}"));
        assert_eq!(role, expected_role);
        assert_eq!(
            deepseek,
            assignment(
                Provider::Deepseek,
                "deepseek-v4-flash",
                Some(ThinkingLevel::High)
            ),
            "deepseek default for {label}"
        );

        let (role, zai) = validate_role_override(label, "zai", None, None)
            .unwrap_or_else(|error| panic!("zai repin for {label} failed: {error}"));
        assert_eq!(role, expected_role);
        assert_eq!(
            zai,
            assignment(Provider::Zai, "glm-5.3-flashx", Some(ThinkingLevel::High)),
            "zai default for {label}"
        );
    }
}

#[test]
fn validate_role_override_explicit_model_keeps_default_high() {
    let (role, resolved) = validate_role_override("mind", "zai", Some("glm-custom"), None)
        .expect("explicit model with default thinking");
    assert_eq!(role, ModelRole::Mind);
    assert_eq!(
        resolved,
        assignment(Provider::Zai, "glm-custom", Some(ThinkingLevel::High))
    );

    let (role, resolved) = validate_role_override(
        "special_circumstances",
        "deepseek",
        Some("deepseek-custom"),
        None,
    )
    .expect("explicit model with default thinking");
    assert_eq!(role, ModelRole::SpecialCircumstances);
    assert_eq!(
        resolved,
        assignment(
            Provider::Deepseek,
            "deepseek-custom",
            Some(ThinkingLevel::High)
        )
    );
}

#[test]
fn validate_role_override_refuses_unknown_role_and_provider() {
    assert_eq!(
        validate_role_override("unknown", "deepseek", None, None),
        Err(ModelRoleValidationError::UnknownRole)
    );
    assert_eq!(
        validate_role_override("Mind", "deepseek", None, None),
        Err(ModelRoleValidationError::UnknownRole)
    );
    assert_eq!(
        validate_role_override("mind", "unknown", None, None),
        Err(ModelRoleValidationError::UnknownProvider)
    );
    assert_eq!(
        validate_role_override("mind", "Deepseek", None, None),
        Err(ModelRoleValidationError::UnknownProvider)
    );
}

#[test]
fn validate_role_override_refuses_cross_kind_providers() {
    assert_eq!(
        validate_role_override("mind", "local_jev", None, None),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        validate_role_override("drone", "local_jev", Some("jev-1.14"), None),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        validate_role_override("special_circumstances", "local_jev", None, Some("high")),
        Err(ModelRoleValidationError::ChatProviderRequired)
    );
    assert_eq!(
        validate_role_override("sub_mind", "local_jev", None, None),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );
    assert_eq!(
        validate_role_override("sub_mind", "deepseek", Some("glm-5.3-flashx"), Some("high")),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );
}

#[test]
fn validate_role_override_refuses_invalid_thinking_level() {
    for level in ["", "bogus", "High", "none"] {
        assert_eq!(
            validate_role_override("mind", "deepseek", None, Some(level)),
            Err(ModelRoleValidationError::InvalidThinkingLevel),
            "thinking level {level:?}"
        );
    }
}

#[test]
fn validate_role_override_refuses_invalid_model_ids() {
    assert_eq!(
        validate_role_override("mind", "deepseek", Some(""), None),
        Err(ModelRoleValidationError::EmptyModelId)
    );
    let oversized = "a".repeat(MAX_MODEL_ID_BYTES + 1);
    assert_eq!(
        validate_role_override("mind", "deepseek", Some(&oversized), None),
        Err(ModelRoleValidationError::OversizedModelId)
    );
    for model_id in [" ", "deepseek flash", "deepseek\tflash", "deepseek\nflash"] {
        assert_eq!(
            validate_role_override("mind", "deepseek", Some(model_id), None),
            Err(ModelRoleValidationError::InvalidModelId),
            "model id {model_id:?}"
        );
    }
    let max_length = "a".repeat(MAX_MODEL_ID_BYTES);
    assert!(validate_role_override("mind", "deepseek", Some(&max_length), None).is_ok());
}

#[test]
fn validate_role_override_role_accepts_chat_roles_and_refuses_sub_mind() {
    for (label, expected) in [
        ("mind", ModelRole::Mind),
        ("drone", ModelRole::Drone),
        ("special_circumstances", ModelRole::SpecialCircumstances),
    ] {
        assert_eq!(validate_role_override_role(label), Ok(expected));
    }
    assert_eq!(
        validate_role_override_role("sub_mind"),
        Err(ModelRoleValidationError::SubMindOverrideForbidden)
    );
    assert_eq!(
        validate_role_override_role("unknown"),
        Err(ModelRoleValidationError::UnknownRole)
    );
    assert_eq!(
        validate_role_override_role("Mind"),
        Err(ModelRoleValidationError::UnknownRole)
    );
}
