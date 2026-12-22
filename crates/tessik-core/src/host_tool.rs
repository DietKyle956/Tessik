//! Host tool bridge seam and pure core gate (ADR 0004, 0007, 0008, 0011).
//!
//! This module is pure: no filesystem, network, process, keychain, ambient
//! clock, or ambient-ID I/O. Every host tool call passes through
//! [`dispatch_host_tool`], which runs [`authorize_host_tool_call`] before any
//! handler side effect; the optional [`ToolPolicy`] seam runs after the gate
//! and is unused in the V1 launch configuration.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

/// Maximum pending host tool calls allowed per Session.
pub const MAX_PENDING_HOST_TOOL_CALLS: usize = 32;
/// Per-call timeout for a pending host tool call.
pub const HOST_TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Closed Drone host tool set (ADR 0008), re-exported from the contract.
pub use tessik_contract::DRONE_HOST_TOOL_NAMES;

/// Stable machine-readable refusal codes produced by the core host-tool gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostToolRefusalCode {
    /// The host tool call id is missing or blank.
    InvalidCallId,
    /// The host tool name is missing or blank.
    InvalidToolName,
    /// The host-stamped scope ids are missing or blank.
    InvalidScope,
    /// The tool is not authorized for the stamped scope.
    UnauthorizedTool,
    /// A scope argument does not match the stamped scope.
    ScopeMismatch,
    /// A Drone scope argument uses a forbidden snake_case field name.
    UnknownField,
    /// The optional pre-call policy refused the call.
    PolicyDenied,
    /// A handler refused the call with a catalog-specific refusal.
    HandlerRefused,
}

impl HostToolRefusalCode {
    /// Stable snake_case wire code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidCallId => "invalid_call_id",
            Self::InvalidToolName => "invalid_tool_name",
            Self::InvalidScope => "invalid_scope",
            Self::UnauthorizedTool => "unauthorized_tool",
            Self::ScopeMismatch => "scope_mismatch",
            Self::UnknownField => "unknown_field",
            Self::PolicyDenied => "policy_denied",
            Self::HandlerRefused => "handler_refused",
        }
    }
}

impl fmt::Display for HostToolRefusalCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Host-stamped authority scope for a host tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToolScope {
    /// The single persistent orchestrator Mind.
    Mind,
    /// One Drone, bound to exactly one Task.
    Drone { task_id: String, drone_id: String },
}

/// One inbound host tool call from a Session.
#[derive(Debug, Clone, PartialEq)]
pub struct HostToolCall {
    /// OMP host tool call correlation id.
    pub id: String,
    /// Optional provider tool call id.
    pub tool_call_id: Option<String>,
    /// Requested host tool name.
    pub tool_name: String,
    /// Raw parsed JSON arguments, validated by the gate and handlers.
    pub arguments: Value,
}

/// Typed host tool refusal with a stable code and sanitized message.
///
/// Messages are deterministic and never echo argument values or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostToolRefusal {
    /// Stable machine-readable refusal code.
    pub code: HostToolRefusalCode,
    /// Human-readable sanitized refusal message.
    pub message: String,
}

impl HostToolRefusal {
    /// Construct a refusal from a stable code and sanitized message.
    pub fn new(code: HostToolRefusalCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for HostToolRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for HostToolRefusal {}

/// Optional pre-call policy seam.
///
/// Runs after the core gate and before any handler side effect. It is unused
/// in the V1 launch configuration (ADR 0011).
pub trait ToolPolicy: Send + Sync {
    /// Check whether this call is permitted by policy.
    fn check(&self, scope: &HostToolScope, call: &HostToolCall) -> Result<(), HostToolRefusal>;
}

/// Pure core gate for one host tool call.
///
/// Validates call identity, tool name, Drone scope and closed tool set, and
/// recursive Drone scope arguments. Mind calls get structural and scope
/// checks only: the Mind host tool catalog and tool-specific schema/argument
/// validation live in handlers/catalogs (TES-24 Mind orchestrator spec), while
/// the Drone closed-set closure is enforced here. Drone scope arguments use
/// only the camelCase contract keys `taskId` and `droneId`; snake_case aliases
/// are refused as [`HostToolRefusalCode::UnknownField`]. Refusal messages never
/// echo argument values or secrets.
pub fn authorize_host_tool_call(
    scope: &HostToolScope,
    call: &HostToolCall,
) -> Result<(), HostToolRefusal> {
    if call.id.trim().is_empty() {
        return Err(HostToolRefusal::new(
            HostToolRefusalCode::InvalidCallId,
            "host tool call id is required",
        ));
    }
    if call.tool_name.trim().is_empty() {
        return Err(HostToolRefusal::new(
            HostToolRefusalCode::InvalidToolName,
            "host tool name is required",
        ));
    }
    let HostToolScope::Drone { task_id, drone_id } = scope else {
        return Ok(());
    };
    if task_id.trim().is_empty() || drone_id.trim().is_empty() {
        return Err(HostToolRefusal::new(
            HostToolRefusalCode::InvalidScope,
            "host tool Drone scope ids are required",
        ));
    }
    if !DRONE_HOST_TOOL_NAMES.contains(&call.tool_name.as_str()) {
        return Err(HostToolRefusal::new(
            HostToolRefusalCode::UnauthorizedTool,
            "host tool is not authorized for Drone scope",
        ));
    }
    validate_drone_arguments(&call.arguments, task_id, drone_id)
}

fn validate_drone_arguments(
    arguments: &Value,
    task_id: &str,
    drone_id: &str,
) -> Result<(), HostToolRefusal> {
    match arguments {
        Value::Object(map) => {
            for (key, value) in map {
                match key.as_str() {
                    "task_id" | "drone_id" => {
                        return Err(HostToolRefusal::new(
                            HostToolRefusalCode::UnknownField,
                            "host tool arguments must use camelCase scope fields",
                        ));
                    }
                    "taskId" if value.as_str() != Some(task_id) => {
                        return Err(HostToolRefusal::new(
                            HostToolRefusalCode::ScopeMismatch,
                            "host tool arguments must match the Drone scope",
                        ));
                    }
                    "droneId" if value.as_str() != Some(drone_id) => {
                        return Err(HostToolRefusal::new(
                            HostToolRefusalCode::ScopeMismatch,
                            "host tool arguments must match the Drone scope",
                        ));
                    }
                    "taskId" | "droneId" => {}
                    _ => {}
                }
                validate_drone_arguments(value, task_id, drone_id)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                validate_drone_arguments(item, task_id, drone_id)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Host tool handler seam.
///
/// Implementations supply only their stamped [`Self::scope`] and the
/// side-effecting [`Self::handle`]. Callers must invoke [`dispatch_host_tool`],
/// which always runs the core gate first, then the optional policy, then the
/// handler; the trait has no overridable dispatch method, so a handler cannot
/// bypass or reorder the gate.
pub trait HostToolHandler: Send + Sync {
    /// Host-stamped scope for this handler's Session.
    fn scope(&self) -> &HostToolScope;

    /// Perform the validated host tool call.
    fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal>;
}

/// Dispatch one host tool call through the core gate.
///
/// Always runs [`authorize_host_tool_call`] on the handler's stamped scope
/// before the optional [`ToolPolicy`] and before [`HostToolHandler::handle`].
/// Handlers cannot bypass this gate.
pub fn dispatch_host_tool(
    handler: &dyn HostToolHandler,
    call: &HostToolCall,
    policy: Option<&dyn ToolPolicy>,
) -> Result<Value, HostToolRefusal> {
    let scope = handler.scope();
    authorize_host_tool_call(scope, call)?;
    if let Some(policy) = policy {
        policy.check(scope, call)?;
    }
    handler.handle(call)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn drone_scope() -> HostToolScope {
        HostToolScope::Drone {
            task_id: "task-123".to_string(),
            drone_id: "drone-456".to_string(),
        }
    }

    fn call(id: &str, tool_name: &str, arguments: Value) -> HostToolCall {
        HostToolCall {
            id: id.to_string(),
            tool_call_id: Some("tool-call-1".to_string()),
            tool_name: tool_name.to_string(),
            arguments,
        }
    }

    struct RecordingHandler {
        scope: HostToolScope,
        handled: AtomicUsize,
        order: Arc<Mutex<Vec<&'static str>>>,
    }

    impl RecordingHandler {
        fn new(scope: HostToolScope) -> Self {
            Self {
                scope,
                handled: AtomicUsize::new(0),
                order: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn handled(&self) -> usize {
            self.handled.load(Ordering::SeqCst)
        }

        fn order(&self) -> Vec<&'static str> {
            self.order.lock().expect("order lock").clone()
        }
    }

    impl HostToolHandler for RecordingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            self.handled.fetch_add(1, Ordering::SeqCst);
            self.order.lock().expect("order lock").push("handler");
            Ok(json!({ "handled": call.id }))
        }
    }

    struct RecordingPolicy {
        allow: bool,
        calls: AtomicUsize,
        seen: Mutex<Vec<(HostToolScope, HostToolCall)>>,
        order: Option<Arc<Mutex<Vec<&'static str>>>>,
    }

    impl RecordingPolicy {
        fn allow() -> Self {
            Self {
                allow: true,
                calls: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                order: None,
            }
        }

        fn deny() -> Self {
            Self {
                allow: false,
                calls: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                order: None,
            }
        }

        fn observing(order: Arc<Mutex<Vec<&'static str>>>) -> Self {
            Self {
                allow: true,
                calls: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                order: Some(order),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn seen(&self) -> Vec<(HostToolScope, HostToolCall)> {
            self.seen.lock().expect("seen lock").clone()
        }
    }

    impl ToolPolicy for RecordingPolicy {
        fn check(&self, scope: &HostToolScope, call: &HostToolCall) -> Result<(), HostToolRefusal> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen
                .lock()
                .expect("seen lock")
                .push((scope.clone(), call.clone()));
            if let Some(order) = &self.order {
                order.lock().expect("order lock").push("policy");
            }
            if self.allow {
                Ok(())
            } else {
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::PolicyDenied,
                    "policy refused call",
                ))
            }
        }
    }

    #[test]
    fn host_tool_constants_match_adr_limits() {
        assert_eq!(MAX_PENDING_HOST_TOOL_CALLS, 32);
        assert_eq!(HOST_TOOL_CALL_TIMEOUT, Duration::from_secs(30));
        assert_eq!(
            DRONE_HOST_TOOL_NAMES,
            &[
                "read_guidance",
                "emit_card",
                "revise_card",
                "withdraw_card",
                "reply_to_card",
                "submit_report",
            ]
        );
    }

    #[test]
    fn gate_refuses_invalid_call_id_and_tool_name_before_side_effects() {
        let handler = RecordingHandler::new(HostToolScope::Mind);
        for invalid_id in ["", "   ", "\t\n"] {
            let result = dispatch_host_tool(
                &handler,
                &call(invalid_id, "read_guidance", json!({})),
                None,
            );
            assert_eq!(
                result,
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::InvalidCallId,
                    "host tool call id is required"
                ))
            );
        }
        for invalid_tool in ["", "   "] {
            let result =
                dispatch_host_tool(&handler, &call("call-1", invalid_tool, json!({})), None);
            assert_eq!(
                result,
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::InvalidToolName,
                    "host tool name is required"
                ))
            );
        }

        let policy = RecordingPolicy::allow();
        let result = dispatch_host_tool(
            &handler,
            &call("", "read_guidance", json!({})),
            Some(&policy),
        );
        assert_eq!(
            result.map_err(|refusal| refusal.code),
            Err(HostToolRefusalCode::InvalidCallId)
        );
        assert_eq!(handler.handled(), 0);
        assert_eq!(policy.calls(), 0);
    }

    #[test]
    fn drone_forbidden_tools_are_refused_before_handler_and_policy() {
        let handler = RecordingHandler::new(drone_scope());
        let policy = RecordingPolicy::allow();
        let forbidden = [
            "create_task",
            "update_task",
            "settle_task",
            "link_tasks",
            "dispatch_drone",
            "steer_drone",
            "finish_drone",
            "cancel_drone",
            "send_message",
            "unknown_tool",
        ];
        for tool_name in forbidden {
            let result = dispatch_host_tool(
                &handler,
                &call("call-1", tool_name, json!({})),
                Some(&policy),
            );
            assert_eq!(
                result,
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::UnauthorizedTool,
                    "host tool is not authorized for Drone scope"
                )),
                "tool {tool_name} must be refused"
            );
        }
        assert_eq!(handler.handled(), 0);
        assert_eq!(policy.calls(), 0);
    }

    #[test]
    fn drone_own_scope_arguments_pass_and_foreign_arguments_are_refused() {
        let handler = RecordingHandler::new(drone_scope());
        let policy = RecordingPolicy::allow();
        let accepted = call(
            "call-1",
            "emit_card",
            json!({
                "taskId": "task-123",
                "droneId": "drone-456",
                "body": {
                    "taskId": "task-123",
                    "nested": [{ "droneId": "drone-456", "taskId": "task-123" }],
                },
            }),
        );
        let result = dispatch_host_tool(&handler, &accepted, Some(&policy))
            .expect("own-scope arguments pass");
        assert_eq!(result, json!({ "handled": "call-1" }));
        assert_eq!(handler.handled(), 1);
        assert_eq!(policy.calls(), 1);

        let scope_mismatches = [
            json!({ "taskId": "other-task" }),
            json!({ "droneId": "other-drone" }),
            json!({ "nested": [{ "droneId": "other-drone" }] }),
            json!({ "taskId": 42 }),
            json!({ "droneId": false }),
            json!({ "nested": { "taskId": ["task-123"] } }),
            json!({ "taskId": null }),
        ];
        for arguments in scope_mismatches {
            let result = dispatch_host_tool(
                &handler,
                &call("call-2", "emit_card", arguments),
                Some(&policy),
            );
            assert_eq!(
                result,
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::ScopeMismatch,
                    "host tool arguments must match the Drone scope"
                ))
            );
        }

        let unknown_fields = [
            json!({ "task_id": "task-123" }),
            json!({ "drone_id": "drone-456" }),
            json!({ "nested": { "task_id": "task-123" } }),
            json!({ "nested": [{ "drone_id": null }] }),
        ];
        for arguments in unknown_fields {
            let result = dispatch_host_tool(
                &handler,
                &call("call-2", "emit_card", arguments),
                Some(&policy),
            );
            assert_eq!(
                result,
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::UnknownField,
                    "host tool arguments must use camelCase scope fields"
                ))
            );
        }
        assert_eq!(handler.handled(), 1);
        assert_eq!(policy.calls(), 1);
    }

    #[test]
    fn drone_empty_scope_ids_are_refused() {
        for scope in [
            HostToolScope::Drone {
                task_id: String::new(),
                drone_id: "drone-456".to_string(),
            },
            HostToolScope::Drone {
                task_id: "   ".to_string(),
                drone_id: "drone-456".to_string(),
            },
            HostToolScope::Drone {
                task_id: "task-123".to_string(),
                drone_id: String::new(),
            },
            HostToolScope::Drone {
                task_id: "task-123".to_string(),
                drone_id: " \t".to_string(),
            },
        ] {
            assert_eq!(
                authorize_host_tool_call(&scope, &call("call-1", "read_guidance", json!({}))),
                Err(HostToolRefusal::new(
                    HostToolRefusalCode::InvalidScope,
                    "host tool Drone scope ids are required"
                ))
            );
        }
    }

    #[test]
    fn mind_scope_checks_structure_only() {
        let handler = RecordingHandler::new(HostToolScope::Mind);
        let anywhere = call(
            "call-1",
            "create_task",
            json!({ "taskId": "another-task", "droneId": 7 }),
        );
        assert_eq!(
            dispatch_host_tool(&handler, &anywhere, None),
            Ok(json!({ "handled": "call-1" }))
        );
        assert_eq!(handler.handled(), 1);

        let invalid = call("", "create_task", json!({}));
        assert_eq!(
            authorize_host_tool_call(&HostToolScope::Mind, &invalid)
                .map_err(|refusal| refusal.code),
            Err(HostToolRefusalCode::InvalidCallId)
        );
        let invalid_tool = call("call-2", " ", json!({}));
        assert_eq!(
            authorize_host_tool_call(&HostToolScope::Mind, &invalid_tool)
                .map_err(|refusal| refusal.code),
            Err(HostToolRefusalCode::InvalidToolName)
        );
    }

    #[test]
    fn policy_runs_after_gate_and_sees_same_scope_and_call() {
        let handler = RecordingHandler::new(drone_scope());
        let policy = RecordingPolicy::observing(handler.order.clone());
        let accepted = call("call-1", "submit_report", json!({ "taskId": "task-123" }));
        assert_eq!(
            dispatch_host_tool(&handler, &accepted, Some(&policy)),
            Ok(json!({ "handled": "call-1" }))
        );
        let seen = policy.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, drone_scope());
        assert_eq!(seen[0].1, accepted);
        assert_eq!(handler.order(), vec!["policy", "handler"]);
        assert_eq!(handler.handled(), 1);
    }

    #[test]
    fn policy_refusal_prevents_handler_and_gate_refusal_prevents_policy() {
        let handler = RecordingHandler::new(HostToolScope::Mind);
        let deny = RecordingPolicy::deny();
        let result = dispatch_host_tool(
            &handler,
            &call("call-1", "get_hub_context", json!({})),
            Some(&deny),
        );
        assert_eq!(
            result,
            Err(HostToolRefusal::new(
                HostToolRefusalCode::PolicyDenied,
                "policy refused call"
            ))
        );
        assert_eq!(deny.calls(), 1);
        assert_eq!(handler.handled(), 0);

        let allow = RecordingPolicy::allow();
        let refused = dispatch_host_tool(&handler, &call("call-2", "", json!({})), Some(&allow));
        assert_eq!(
            refused.map_err(|refusal| refusal.code),
            Err(HostToolRefusalCode::InvalidToolName)
        );
        assert_eq!(allow.calls(), 0);
        assert_eq!(handler.handled(), 0);
    }

    #[test]
    fn refusal_messages_are_deterministic_and_never_echo_arguments() {
        let secret = "super-secret-argument-value";
        let scope = drone_scope();
        let first = authorize_host_tool_call(
            &scope,
            &call("call-1", "emit_card", json!({ "taskId": secret })),
        )
        .expect_err("foreign task id refused");
        let second = authorize_host_tool_call(
            &scope,
            &call(
                "call-1",
                "emit_card",
                json!({ "taskId": "different-value" }),
            ),
        )
        .expect_err("foreign task id refused");
        assert_eq!(first, second);
        assert_eq!(first.code, HostToolRefusalCode::ScopeMismatch);
        assert_eq!(first.code.as_str(), "scope_mismatch");
        assert!(!first.message.contains(secret));
        assert_eq!(
            first.to_string(),
            "scope_mismatch: host tool arguments must match the Drone scope"
        );
        assert!(!format!("{first:?}").contains(secret));
    }

    #[test]
    fn refusal_codes_have_stable_wire_strings() {
        let cases = [
            (HostToolRefusalCode::InvalidCallId, "invalid_call_id"),
            (HostToolRefusalCode::InvalidToolName, "invalid_tool_name"),
            (HostToolRefusalCode::InvalidScope, "invalid_scope"),
            (HostToolRefusalCode::UnauthorizedTool, "unauthorized_tool"),
            (HostToolRefusalCode::ScopeMismatch, "scope_mismatch"),
            (HostToolRefusalCode::UnknownField, "unknown_field"),
            (HostToolRefusalCode::PolicyDenied, "policy_denied"),
            (HostToolRefusalCode::HandlerRefused, "handler_refused"),
        ];
        for (code, wire) in cases {
            assert_eq!(code.as_str(), wire);
            assert_eq!(code.to_string(), wire);
        }
    }
}
