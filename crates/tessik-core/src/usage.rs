//! Usage ledger domain types and validation (ADR 0005).

/// The model role that produced one usage event row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRole {
    /// The persistent orchestrator Mind.
    Mind,
    /// A dispatched Drone or Special Circumstances reviewer.
    Drone,
    /// A Special Circumstances reviewer Drone.
    SpecialCircumstances,
    /// A bounded one-shot Sub-Mind call.
    SubMind,
}

impl UsageRole {
    /// Stable lowercase wire/storage spelling for this role.
    pub fn as_str(&self) -> &'static str {
        match self {
            UsageRole::Mind => "mind",
            UsageRole::Drone => "drone",
            UsageRole::SpecialCircumstances => "special_circumstances",
            UsageRole::SubMind => "sub_mind",
        }
    }

    /// Parse the stable lowercase spelling of a role.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mind" => Some(UsageRole::Mind),
            "drone" => Some(UsageRole::Drone),
            "special_circumstances" => Some(UsageRole::SpecialCircumstances),
            "sub_mind" => Some(UsageRole::SubMind),
            _ => None,
        }
    }
}

/// One usage ledger row for an OMP assistant message or Sub-Mind call.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageEventRecord {
    pub id: String,
    pub session_id: Option<String>,
    pub message_id: Option<String>,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub role: UsageRole,
    pub purpose: Option<String>,
    pub provider: String,
    pub model_id: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    pub cost_input_usd: Option<f64>,
    pub cost_output_usd: Option<f64>,
    pub cost_cache_read_usd: Option<f64>,
    pub cost_cache_write_usd: Option<f64>,
    pub cost_total_usd: Option<f64>,
    pub created_at_ms: i64,
}

impl UsageEventRecord {
    /// Validate this usage row before persistence.
    pub fn validate(&self) -> Result<(), UsageValidationError> {
        if self.id.trim().is_empty() {
            return Err(UsageValidationError::EmptyId);
        }
        if self
            .session_id
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(UsageValidationError::EmptySessionId);
        }
        if self
            .message_id
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(UsageValidationError::EmptyMessageId);
        }
        if self.model_id.trim().is_empty() {
            return Err(UsageValidationError::EmptyModelId);
        }
        if [
            self.project_id.as_deref(),
            self.task_id.as_deref(),
            self.drone_id.as_deref(),
            self.purpose.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|value| value.trim().is_empty())
        {
            return Err(UsageValidationError::EmptyOptionalField);
        }
        if !matches!(self.provider.as_str(), "deepseek" | "zai" | "local_jev") {
            return Err(UsageValidationError::UnsupportedProvider);
        }
        if self.session_id.is_some() != self.message_id.is_some() {
            return Err(UsageValidationError::SessionMessageMismatch);
        }
        if self.role == UsageRole::SubMind {
            if self.session_id.is_some() || self.message_id.is_some() {
                return Err(UsageValidationError::SubMindHasSessionOrMessage);
            }
        } else {
            if self.session_id.is_none() || self.message_id.is_none() {
                return Err(UsageValidationError::NonSubMindMissingSessionOrMessage);
            }
            if self.purpose.is_some() {
                return Err(UsageValidationError::NonSubMindHasPurpose);
            }
        }
        for cost in [
            self.cost_input_usd,
            self.cost_output_usd,
            self.cost_cache_read_usd,
            self.cost_cache_write_usd,
            self.cost_total_usd,
        ]
        .into_iter()
        .flatten()
        {
            if !cost.is_finite() {
                return Err(UsageValidationError::NonFiniteCost);
            }
            if cost < 0.0 {
                return Err(UsageValidationError::NegativeCost);
            }
        }
        if self.created_at_ms < 0 {
            return Err(UsageValidationError::NegativeCreatedAt);
        }
        Ok(())
    }
}

/// Validation failure for a usage ledger row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageValidationError {
    /// The row identifier was empty.
    EmptyId,
    /// The session identifier was empty.
    EmptySessionId,
    /// The message identifier was empty.
    EmptyMessageId,
    /// The model identifier was empty.
    EmptyModelId,
    /// A supplied optional context string was empty.
    EmptyOptionalField,
    /// The provider is not one of the supported providers.
    UnsupportedProvider,
    /// Only one of session and message identifiers was present.
    SessionMessageMismatch,
    /// A Sub-Mind row carried a session or message identifier.
    SubMindHasSessionOrMessage,
    /// A non-Sub-Mind row was missing a session or message identifier.
    NonSubMindMissingSessionOrMessage,
    /// A non-Sub-Mind row carried a purpose.
    NonSubMindHasPurpose,
    /// A supplied cost was not finite.
    NonFiniteCost,
    /// A supplied cost was negative.
    NegativeCost,
    /// The creation timestamp was negative.
    NegativeCreatedAt,
}

impl UsageValidationError {
    /// Stable sanitized message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            UsageValidationError::EmptyId => "usage event id must not be empty",
            UsageValidationError::EmptySessionId => "usage session id must not be empty",
            UsageValidationError::EmptyMessageId => "usage message id must not be empty",
            UsageValidationError::EmptyModelId => "usage model id must not be empty",
            UsageValidationError::EmptyOptionalField => {
                "usage optional fields must not be empty when present"
            }
            UsageValidationError::UnsupportedProvider => "usage provider is not supported",
            UsageValidationError::SessionMessageMismatch => {
                "usage session and message ids must be set together"
            }
            UsageValidationError::SubMindHasSessionOrMessage => {
                "sub-mind usage rows must not carry a session or message id"
            }
            UsageValidationError::NonSubMindMissingSessionOrMessage => {
                "non-sub-mind usage rows require session and message ids"
            }
            UsageValidationError::NonSubMindHasPurpose => {
                "non-sub-mind usage rows must not carry a purpose"
            }
            UsageValidationError::NonFiniteCost => "usage cost must be finite",
            UsageValidationError::NegativeCost => "usage cost must not be negative",
            UsageValidationError::NegativeCreatedAt => {
                "usage created timestamp must not be negative"
            }
        }
    }
}

impl std::fmt::Display for UsageValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for UsageValidationError {}

/// Generate a new usage event identifier as a UUIDv7 string.
pub fn new_usage_event_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_record() -> UsageEventRecord {
        UsageEventRecord {
            id: "01960000-0000-7000-8000-000000000001".to_string(),
            session_id: Some("session-1".to_string()),
            message_id: Some("message-1".to_string()),
            project_id: Some("project-1".to_string()),
            task_id: Some("task-1".to_string()),
            drone_id: Some("drone-1".to_string()),
            role: UsageRole::Mind,
            purpose: None,
            provider: "deepseek".to_string(),
            model_id: "deepseek-chat".to_string(),
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            total_tokens: 30,
            reasoning_tokens: None,
            context_tokens: None,
            cost_input_usd: None,
            cost_output_usd: None,
            cost_cache_read_usd: None,
            cost_cache_write_usd: None,
            cost_total_usd: None,
            created_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn usage_role_spellings_roundtrip() {
        let roles = [
            (UsageRole::Mind, "mind"),
            (UsageRole::Drone, "drone"),
            (UsageRole::SpecialCircumstances, "special_circumstances"),
            (UsageRole::SubMind, "sub_mind"),
        ];
        for (role, spelling) in roles {
            assert_eq!(role.as_str(), spelling);
            assert_eq!(UsageRole::parse(spelling), Some(role));
        }
        assert_eq!(UsageRole::parse("unknown"), None);
        assert_eq!(UsageRole::parse("Mind"), None);
    }

    #[test]
    fn new_usage_event_id_is_a_unique_uuidv7_string() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let id = new_usage_event_id();
            let parsed = uuid::Uuid::parse_str(&id).expect("usage id parses as a UUID");
            assert_eq!(parsed.get_version_num(), 7);
            assert_eq!(parsed.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
            assert!(seen.insert(id), "usage ids must be unique");
        }
    }

    #[test]
    fn valid_mind_and_sub_mind_records_are_accepted_with_zero_values() {
        let mind = valid_record();
        assert_eq!(mind.validate(), Ok(()));

        let zero = UsageEventRecord {
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            created_at_ms: 0,
            ..valid_record()
        };
        assert_eq!(zero.validate(), Ok(()));

        for provider in ["deepseek", "zai", "local_jev"] {
            let record = UsageEventRecord {
                provider: provider.to_string(),
                ..valid_record()
            };
            assert_eq!(record.validate(), Ok(()));
        }

        let sub_mind = UsageEventRecord {
            session_id: None,
            message_id: None,
            role: UsageRole::SubMind,
            purpose: Some("classify".to_string()),
            ..valid_record()
        };
        assert_eq!(sub_mind.validate(), Ok(()));

        let sub_mind_no_purpose = UsageEventRecord {
            purpose: None,
            ..sub_mind
        };
        assert_eq!(sub_mind_no_purpose.validate(), Ok(()));
    }

    #[test]
    fn optional_costs_stay_none_and_zero_cost_is_accepted() {
        let record = valid_record();
        assert_eq!(record.cost_input_usd, None);
        assert_eq!(record.cost_output_usd, None);
        assert_eq!(record.cost_cache_read_usd, None);
        assert_eq!(record.cost_cache_write_usd, None);
        assert_eq!(record.cost_total_usd, None);
        assert_eq!(record.validate(), Ok(()));

        let zero_costs = UsageEventRecord {
            cost_input_usd: Some(0.0),
            cost_output_usd: Some(0.0),
            cost_cache_read_usd: Some(0.0),
            cost_cache_write_usd: Some(0.0),
            cost_total_usd: Some(0.0),
            ..valid_record()
        };
        assert_eq!(zero_costs.validate(), Ok(()));
    }

    #[test]
    fn validation_refuses_malformed_records() {
        let cases: [(&str, UsageEventRecord); 19] = [
            (
                "empty id",
                UsageEventRecord {
                    id: String::new(),
                    ..valid_record()
                },
            ),
            (
                "empty session id",
                UsageEventRecord {
                    session_id: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "empty message id",
                UsageEventRecord {
                    message_id: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "empty model id",
                UsageEventRecord {
                    model_id: String::new(),
                    ..valid_record()
                },
            ),
            (
                "empty project id",
                UsageEventRecord {
                    project_id: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "empty task id",
                UsageEventRecord {
                    task_id: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "empty drone id",
                UsageEventRecord {
                    drone_id: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "empty purpose",
                UsageEventRecord {
                    session_id: None,
                    message_id: None,
                    role: UsageRole::SubMind,
                    purpose: Some(String::new()),
                    ..valid_record()
                },
            ),
            (
                "unsupported provider",
                UsageEventRecord {
                    provider: "openai".to_string(),
                    ..valid_record()
                },
            ),
            (
                "empty provider",
                UsageEventRecord {
                    provider: String::new(),
                    ..valid_record()
                },
            ),
            (
                "session without message",
                UsageEventRecord {
                    message_id: None,
                    ..valid_record()
                },
            ),
            (
                "message without session",
                UsageEventRecord {
                    session_id: None,
                    ..valid_record()
                },
            ),
            (
                "sub-mind with session and message",
                UsageEventRecord {
                    role: UsageRole::SubMind,
                    purpose: Some("classify".to_string()),
                    ..valid_record()
                },
            ),
            (
                "non-sub-mind without session and message",
                UsageEventRecord {
                    session_id: None,
                    message_id: None,
                    ..valid_record()
                },
            ),
            (
                "non-sub-mind with purpose",
                UsageEventRecord {
                    purpose: Some("classify".to_string()),
                    ..valid_record()
                },
            ),
            (
                "nan cost",
                UsageEventRecord {
                    cost_total_usd: Some(f64::NAN),
                    ..valid_record()
                },
            ),
            (
                "infinite cost",
                UsageEventRecord {
                    cost_input_usd: Some(f64::INFINITY),
                    ..valid_record()
                },
            ),
            (
                "negative cost",
                UsageEventRecord {
                    cost_output_usd: Some(-0.01),
                    ..valid_record()
                },
            ),
            (
                "negative created timestamp",
                UsageEventRecord {
                    created_at_ms: -1,
                    ..valid_record()
                },
            ),
        ];
        for (label, record) in cases {
            assert!(record.validate().is_err(), "{label} must be refused");
        }
    }

    #[test]
    fn validation_error_implements_std_error_and_display() {
        fn assert_error<T: std::error::Error>() {}
        assert_error::<UsageValidationError>();
        let error = UsageValidationError::UnsupportedProvider;
        assert!(!error.to_string().is_empty());
        assert!(!error.to_string().contains('\0'));
    }
}
