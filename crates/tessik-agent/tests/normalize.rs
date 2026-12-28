//! Normalized OMP frame coverage through the pure `SessionNormalizer`.
//!
//! Every expected value is an explicit contract literal independent of the
//! normalizer implementation. Raw OMP frame tags never appear in emitted
//! events.

mod common;

use common::{CONTRACT_EVENT_TYPES, RAW_ONLY_FRAME_TYPES};
use serde_json::{Value, json};
use tessik_agent::normalize::{
    NormalizedBatch, SessionNormalizer, ToolAuditEntry, ToolAuditPhase, UsageFact,
};
use tessik_contract::{
    AssistantBlock, NoticeLevel, Provider, SESSION_ARGUMENTS_JSON_MAX_BYTES,
    SESSION_ERROR_MESSAGE_MAX_BYTES, SESSION_RESULT_JSON_MAX_BYTES, SessionAssistantMessage,
    SessionDelta, SessionEvent, SessionModelChanged, SessionNotice, SessionPendingTool,
    SessionSnapshotPayload, SessionStatusPayload, SessionStatusState, SessionSteeringUpdated,
    SessionTextBlock, SessionThinkingBlock, SessionToolCallFinished, SessionToolCallStarted,
    SessionUsage, SessionUserMessage, ThinkingLevel, ToolOrigin,
};
use tessik_core::Secret;
use tessik_core::redaction::Redactor;

const SESSION_ID: &str = "session-normalize";

fn normalizer() -> SessionNormalizer {
    SessionNormalizer::new(SESSION_ID.to_string(), Redactor::default())
}

fn empty() -> NormalizedBatch {
    NormalizedBatch::default()
}

fn expected_event(value: Value) -> SessionEvent {
    serde_json::from_value(value).expect("expected contract event literal")
}

fn usage(value: Value) -> SessionUsage {
    serde_json::from_value(value).expect("expected usage literal")
}

fn assert_no_raw_tags(batch: &NormalizedBatch) {
    for event in &batch.events {
        let value = serde_json::to_value(event).expect("serialize normalized event");
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .expect("event type string");
        assert!(
            !RAW_ONLY_FRAME_TYPES.contains(&event_type),
            "raw frame type leaked into normalized event: {event_type}"
        );
        assert!(
            CONTRACT_EVENT_TYPES.contains(&event_type),
            "unexpected event type emitted: {event_type}"
        );
        let text = serde_json::to_string(event).expect("serialize normalized event");
        assert!(!text.contains("assistantMessageEvent"));
        assert!(!text.contains("sessionSettled"));
    }
}

#[test]
fn user_message_end_is_normalized_with_text_blocks_and_default_steering() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-user-1",
        "message": {
            "role": "user",
            "content": [
                {"type": "thinking", "thinking": "ignored user block"},
                {"type": "text", "text": "Summarize "},
                {"type": "image", "data": "ignored"},
                {"type": "text", "text": "the current task status."},
            ],
            "timestamp": 1_766_000_000_000u64,
        },
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(
        batch,
        NormalizedBatch {
            events: vec![expected_event(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-user-1",
                    "text": "Summarize the current task status.",
                    "steering": false,
                },
            }))],
            usage: None,
        }
    );
    assert_no_raw_tags(&batch);
}

#[test]
fn user_message_end_keeps_steering_flag() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-user-2",
        "message": {
            "role": "user",
            "content": [{"type": "text", "text": "focus"}],
            "steering": true,
        },
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(
        batch.events,
        vec![SessionEvent::UserMessage(SessionUserMessage {
            message_id: "msg-user-2".to_string(),
            text: "focus".to_string(),
            steering: true,
        })]
    );
}

#[test]
fn assistant_message_preserves_raw_block_order_and_usage_with_cost() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-1",
        "message": {
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "First check the fixture bytes."},
                {"type": "tool_use", "id": "ignored-block"},
                {"type": "text", "text": "I reviewed the failing test."},
            ],
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "usage": {
                "input": 1200,
                "output": 340,
                "cacheRead": 100,
                "cacheWrite": 50,
                "totalTokens": 1690,
                "reasoningTokens": 80,
                "contextTokens": 2048,
                "cost": {
                    "input": 0.0012,
                    "output": 0.0034,
                    "cacheRead": 0.0001,
                    "cacheWrite": 0.0002,
                    "total": 0.0049,
                },
            },
            "stopReason": "stop",
        },
    });

    let batch = normalizer.normalize(&frame);

    let expected_usage_json = json!({
        "inputTokens": 1200,
        "outputTokens": 340,
        "cacheReadTokens": 100,
        "cacheWriteTokens": 50,
        "totalTokens": 1690,
        "reasoningTokens": 80,
        "contextTokens": 2048,
        "costInputUsd": 0.0012,
        "costOutputUsd": 0.0034,
        "costCacheReadUsd": 0.0001,
        "costCacheWriteUsd": 0.0002,
        "costTotalUsd": 0.0049,
    });
    assert_eq!(
        batch.events,
        vec![SessionEvent::AssistantMessage(SessionAssistantMessage {
            message_id: "msg-assistant-1".to_string(),
            blocks: vec![
                AssistantBlock::Thinking(SessionThinkingBlock {
                    thinking: "First check the fixture bytes.".to_string(),
                }),
                AssistantBlock::Text(SessionTextBlock {
                    text: "I reviewed the failing test.".to_string(),
                }),
            ],
            stop_reason: "stop".to_string(),
            usage: Some(usage(expected_usage_json.clone())),
        })]
    );
    assert_eq!(
        batch.usage,
        Some(UsageFact {
            session_id: SESSION_ID.to_string(),
            message_id: "msg-assistant-1".to_string(),
            provider: Some(Provider::Deepseek),
            model_id: Some("deepseek-v4-flash".to_string()),
            usage: usage(expected_usage_json),
        })
    );
    assert_no_raw_tags(&batch);
}

#[test]
fn assistant_usage_without_cost_leaves_optional_fields_absent() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-2",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "The contract round-trips."}],
            "provider": "zai",
            "model": "glm-5",
            "usage": {
                "input": 100,
                "output": 25,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 125,
            },
            "stopReason": "stop",
        },
    });

    let batch = normalizer.normalize(&frame);

    let expected_usage = usage(json!({
        "inputTokens": 100,
        "outputTokens": 25,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": 125,
    }));
    assert_eq!(
        batch.events,
        vec![expected_event(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-2",
                "blocks": [{"type": "text", "content": {"text": "The contract round-trips."}}],
                "stopReason": "stop",
                "usage": {
                    "inputTokens": 100,
                    "outputTokens": 25,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                    "totalTokens": 125,
                },
            },
        }))]
    );
    let expected_json = serde_json::to_value(&batch.events[0]).expect("serialize event");
    let usage_json = &expected_json["content"]["usage"];
    assert!(usage_json.get("reasoningTokens").is_none());
    assert!(usage_json.get("contextTokens").is_none());
    assert!(usage_json.get("costInputUsd").is_none());
    assert!(usage_json.get("costTotalUsd").is_none());
    assert_eq!(
        batch.usage,
        Some(UsageFact {
            session_id: SESSION_ID.to_string(),
            message_id: "msg-assistant-2".to_string(),
            provider: Some(Provider::Zai),
            model_id: Some("glm-5".to_string()),
            usage: expected_usage,
        })
    );
}

#[test]
fn assistant_usage_keeps_explicit_zero_values() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-zero",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "zero"}],
            "provider": "local_jev",
            "model": "jev-local",
            "usage": {
                "input": 0,
                "output": 0,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 0,
                "reasoningTokens": 0,
                "contextTokens": 0,
                "cost": {
                    "input": 0.0,
                    "output": 0.0,
                    "cacheRead": 0.0,
                    "cacheWrite": 0.0,
                    "total": 0.0,
                },
            },
            "stopReason": "stop",
        },
    });

    let batch = normalizer.normalize(&frame);

    let expected_usage = usage(json!({
        "inputTokens": 0,
        "outputTokens": 0,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": 0,
        "reasoningTokens": 0,
        "contextTokens": 0,
        "costInputUsd": 0.0,
        "costOutputUsd": 0.0,
        "costCacheReadUsd": 0.0,
        "costCacheWriteUsd": 0.0,
        "costTotalUsd": 0.0,
    }));
    assert_eq!(
        batch.usage,
        Some(UsageFact {
            session_id: SESSION_ID.to_string(),
            message_id: "msg-assistant-zero".to_string(),
            provider: Some(Provider::LocalJev),
            model_id: Some("jev-local".to_string()),
            usage: expected_usage.clone(),
        })
    );
    match &batch.events[0] {
        SessionEvent::AssistantMessage(message) => {
            assert_eq!(message.usage, Some(expected_usage));
        }
        other => panic!("expected assistant message, got {other:?}"),
    }
}

#[test]
fn assistant_message_without_usage_or_unknown_provider_emits_no_usage_fact() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-none",
        "message": {
            "role": "assistant",
            "content": [{"type": "thinking", "thinking": "Drafting."}, {"type": "text", "text": "Done."}],
            "provider": "mystery",
            "model": "",
            "stopReason": "stop",
        },
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(batch.usage, None);
    assert_eq!(
        batch.events,
        vec![expected_event(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-none",
                "blocks": [
                    {"type": "thinking", "content": {"thinking": "Drafting."}},
                    {"type": "text", "content": {"text": "Done."}},
                ],
                "stopReason": "stop",
            },
        }))]
    );
}

#[test]
fn invalid_required_usage_omits_usage_instead_of_guessing() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-invalid-usage",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "Done."}],
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "usage": {
                "input": 12,
                "output": 4,
                "cacheRead": 0,
                "totalTokens": 16,
            },
            "stopReason": "stop",
        },
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(batch.usage, None);
    match &batch.events[0] {
        SessionEvent::AssistantMessage(message) => assert_eq!(message.usage, None),
        other => panic!("expected assistant message, got {other:?}"),
    }
}

#[test]
fn duplicate_assistant_message_id_emits_usage_fact_on_every_frame() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "message_end",
        "messageId": "msg-assistant-dup",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "Done."}],
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "usage": {
                "input": 10,
                "output": 5,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 15,
            },
            "stopReason": "stop",
        },
    });

    let expected_usage_fact = UsageFact {
        session_id: SESSION_ID.to_string(),
        message_id: "msg-assistant-dup".to_string(),
        provider: Some(Provider::Deepseek),
        model_id: Some("deepseek-v4-flash".to_string()),
        usage: usage(json!({
            "inputTokens": 10,
            "outputTokens": 5,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "totalTokens": 15,
        })),
    };

    let first = normalizer.normalize(&frame);
    let second = normalizer.normalize(&frame);

    assert_eq!(first.events.len(), 1);
    assert_eq!(first.usage.as_ref(), Some(&expected_usage_fact));
    assert_eq!(second.events.len(), 1);
    assert_eq!(second.usage.as_ref(), Some(&expected_usage_fact));
    assert_eq!(
        second.events,
        vec![expected_event(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-dup",
                "blocks": [{"type": "text", "content": {"text": "Done."}}],
                "stopReason": "stop",
                "usage": {
                    "inputTokens": 10,
                    "outputTokens": 5,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                    "totalTokens": 15,
                },
            },
        }))]
    );
}

// ---------------------------------------------------------------------------
// Tool call frames and truncation boundaries
// ---------------------------------------------------------------------------

#[test]
fn tool_execution_start_emits_built_in_tool_call_with_compact_arguments() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "args": {"path": "crates/tessik-contract/src/lib.rs"},
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(
        batch,
        NormalizedBatch {
            events: vec![expected_event(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-call-1",
                    "toolName": "read",
                    "argumentsJson": "{\"path\":\"crates/tessik-contract/src/lib.rs\"}",
                    "origin": "built_in",
                },
            }))],
            usage: None,
        }
    );
    assert_no_raw_tags(&batch);
}

#[test]
fn bash_command_arguments_and_edit_facts_are_preserved_without_synthesizing_fields() {
    let mut normalizer = normalizer();

    let bash = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-bash",
        "toolName": "bash",
        "args": {"command": "cargo test --locked", "timeout": 30},
    }));
    assert_eq!(
        bash.events,
        vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "tool-bash".to_string(),
            tool_name: "bash".to_string(),
            arguments_json: "{\"command\":\"cargo test --locked\",\"timeout\":30}".to_string(),
            origin: ToolOrigin::BuiltIn,
        })]
    );

    let edit = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-edit",
        "toolName": "edit",
        "args": {"path": "src/lib.rs", "oldText": "before", "newText": "after"},
    }));
    assert_eq!(
        edit.events,
        vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "tool-edit".to_string(),
            tool_name: "edit".to_string(),
            arguments_json:
                "{\"newText\":\"after\",\"oldText\":\"before\",\"path\":\"src/lib.rs\"}".to_string(),
            origin: ToolOrigin::BuiltIn,
        })]
    );
}

#[test]
fn missing_tool_arguments_skip_start_frame_without_event_pending_tool_or_audit() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-missing-args",
        "toolName": "ls",
    }));

    assert_eq!(batch, empty());
    assert!(normalizer.tool_audits().is_empty());
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "idle", "pendingTools": []},
        }))
    );
}

#[test]
fn explicit_null_tool_arguments_are_preserved_as_reported_null() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-null-args",
        "toolName": "ls",
        "args": null,
    }));

    assert_eq!(
        batch.events,
        vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "tool-null-args".to_string(),
            tool_name: "ls".to_string(),
            arguments_json: "null".to_string(),
            origin: ToolOrigin::BuiltIn,
        })]
    );
    let expected = vec![ToolAuditEntry {
        tool_call_id: "tool-null-args".to_string(),
        tool_name: "ls".to_string(),
        phase: ToolAuditPhase::Started,
        arguments_json: Some("null".to_string()),
        result_json: None,
        is_error: None,
        truncated: None,
    }];
    assert_eq!(normalizer.tool_audits(), expected.as_slice());
}

#[test]
fn tool_execution_end_emits_finished_event_with_reported_result() {
    let mut normalizer = normalizer();
    let with_result = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "result": {"bytes": 42, "path": "README.md"},
        "isError": false,
    }));
    assert_eq!(
        with_result,
        NormalizedBatch {
            events: vec![expected_event(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-call-1",
                    "toolName": "read",
                    "isError": false,
                    "resultJson": "{\"bytes\":42,\"path\":\"README.md\"}",
                    "truncated": false,
                },
            }))],
            usage: None,
        }
    );
    assert_no_raw_tags(&with_result);
}

#[test]
fn missing_tool_result_skips_end_frame_without_event_pending_removal_or_audit() {
    let mut normalizer = normalizer();
    let started = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-missing-result",
        "toolName": "bash",
        "args": {"command": "true"},
    }));
    assert_eq!(started.events.len(), 1);
    let audits_after_start = normalizer.tool_audits().len();

    let without_result = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-missing-result",
        "toolName": "bash",
        "isError": true,
    }));

    assert_eq!(without_result, empty());
    assert_eq!(normalizer.tool_audits().len(), audits_after_start);
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "idle",
                "pendingTools": [{"toolCallId": "tool-missing-result", "toolName": "bash"}],
            },
        }))
    );
}

#[test]
fn explicit_null_tool_result_is_preserved_as_reported_null() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-null-result",
        "toolName": "bash",
        "result": null,
        "isError": true,
    }));

    assert_eq!(
        batch.events,
        vec![SessionEvent::ToolCallFinished(SessionToolCallFinished {
            tool_call_id: "tool-null-result".to_string(),
            tool_name: "bash".to_string(),
            is_error: true,
            result_json: "null".to_string(),
            truncated: false,
        })]
    );
    let expected = vec![ToolAuditEntry {
        tool_call_id: "tool-null-result".to_string(),
        tool_name: "bash".to_string(),
        phase: ToolAuditPhase::Finished,
        arguments_json: None,
        result_json: Some("null".to_string()),
        is_error: Some(true),
        truncated: Some(false),
    }];
    assert_eq!(normalizer.tool_audits(), expected.as_slice());
}

#[test]
fn tool_execution_end_requires_typed_ids_and_is_error_bool() {
    let mut normalizer = normalizer();
    let before = normalizer.snapshot_event();

    let missing_is_error = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "result": {"ok": true},
    }));
    assert_eq!(missing_is_error, empty());

    let invalid_is_error = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "isError": "false",
    }));
    assert_eq!(invalid_is_error, empty());

    let missing_id = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolName": "read",
        "isError": false,
    }));
    assert_eq!(missing_id, empty());

    let missing_result = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "isError": false,
    }));
    assert_eq!(missing_result, empty());
    assert_eq!(normalizer.snapshot_event(), before);
    assert!(normalizer.tool_audits().is_empty());
}

#[test]
fn tool_execution_update_emits_nothing_and_leaves_pending_tools_unchanged() {
    let mut normalizer = normalizer();
    let started = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-call-live",
        "toolName": "bash",
        "args": {"command": "sleep 1"},
    }));
    assert_eq!(started.events.len(), 1);

    let update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-call-live",
        "toolName": "bash",
        "partialResult": "chunk of raw output",
        "args": {"command": "should-not-leak"},
        "result": {"secret": "should-not-leak"},
    }));

    assert_eq!(update, empty());
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "idle",
                "pendingTools": [{"toolCallId": "tool-call-live", "toolName": "bash"}],
            },
        }))
    );
}

#[test]
fn tool_start_update_end_record_three_audit_phases() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-three",
        "toolName": "bash",
        "args": {"command": "echo hi"},
    }));
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "tool_execution_update",
            "toolCallId": "tool-three",
            "toolName": "bash",
            "partialResult": "hi\n",
        })),
        empty()
    );
    normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-three",
        "toolName": "bash",
        "result": "ok",
        "isError": false,
    }));

    let audits = normalizer.tool_audits();
    assert_eq!(audits.len(), 3);
    assert_eq!(
        audits.iter().map(|entry| entry.phase).collect::<Vec<_>>(),
        vec![
            ToolAuditPhase::Started,
            ToolAuditPhase::Updated,
            ToolAuditPhase::Finished
        ]
    );
    assert_eq!(
        audits[0].arguments_json.as_deref(),
        Some("{\"command\":\"echo hi\"}")
    );
    assert_eq!(audits[0].result_json, None);
    assert_eq!(audits[0].is_error, None);
    assert_eq!(audits[0].truncated, None);
    assert_eq!(audits[1].arguments_json, None);
    assert_eq!(audits[1].result_json.as_deref(), Some("\"hi\\n\""));
    assert_eq!(audits[1].is_error, None);
    assert_eq!(audits[1].truncated, Some(false));
    assert_eq!(audits[2].arguments_json, None);
    assert_eq!(audits[2].result_json.as_deref(), Some("\"ok\""));
    assert_eq!(audits[2].is_error, Some(false));
    assert_eq!(audits[2].truncated, Some(false));
}

#[test]
fn tool_lifecycle_is_audited_with_only_reported_fields() {
    let mut normalizer = normalizer();
    let start = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-audit",
        "toolName": "bash",
        "args": {"command": "echo hi"},
        "rawStartSecret": "START-SECRET-NEVER-AUDIT",
    }));
    assert_eq!(start.events.len(), 1);

    let partial_only = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-audit",
        "toolName": "bash",
        "partialResult": "chunk",
        "unknownRaw": "RAW-FRAME-SECRET",
    }));
    assert_eq!(partial_only, empty());

    let args_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-audit",
        "toolName": "bash",
        "args": {"path": "src/lib.rs"},
    }));
    assert_eq!(args_update, empty());

    let result_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-audit",
        "toolName": "bash",
        "result": {"done": true},
        "isError": true,
        "extra": "EXCLUDED",
    }));
    assert_eq!(result_update, empty());

    let empty_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-audit",
        "toolName": "bash",
    }));
    assert_eq!(empty_update, empty());

    let malformed_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "missing-name",
        "partialResult": "x",
    }));
    assert_eq!(malformed_update, empty());

    let end = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-audit",
        "toolName": "bash",
        "result": {"exitCode": 0},
        "isError": false,
    }));
    assert_eq!(end.events.len(), 1);

    let expected = vec![
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Started,
            arguments_json: Some("{\"command\":\"echo hi\"}".to_string()),
            result_json: None,
            is_error: None,
            truncated: None,
        },
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Updated,
            arguments_json: None,
            result_json: Some("\"chunk\"".to_string()),
            is_error: None,
            truncated: Some(false),
        },
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Updated,
            arguments_json: Some("{\"path\":\"src/lib.rs\"}".to_string()),
            result_json: None,
            is_error: None,
            truncated: Some(false),
        },
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Updated,
            arguments_json: None,
            result_json: Some("{\"done\":true}".to_string()),
            is_error: Some(true),
            truncated: Some(false),
        },
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Updated,
            arguments_json: None,
            result_json: None,
            is_error: None,
            truncated: None,
        },
        ToolAuditEntry {
            tool_call_id: "tool-audit".to_string(),
            tool_name: "bash".to_string(),
            phase: ToolAuditPhase::Finished,
            arguments_json: None,
            result_json: Some("{\"exitCode\":0}".to_string()),
            is_error: Some(false),
            truncated: Some(false),
        },
    ];
    assert_eq!(normalizer.tool_audits(), expected.as_slice());
    let audit_debug = format!("{:?}", normalizer.tool_audits());
    assert!(!audit_debug.contains("START-SECRET-NEVER-AUDIT"));
    assert!(!audit_debug.contains("RAW-FRAME-SECRET"));
    assert!(!audit_debug.contains("EXCLUDED"));
}

#[test]
fn tool_update_over_cap_payloads_set_audit_truncation_flag() {
    let mut normalizer = normalizer();
    let over_args = "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 10);
    let over_result = "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 10);

    let args_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-update-args",
        "toolName": "edit",
        "args": {"path": over_args},
    }));
    assert_eq!(args_update, empty());
    assert_eq!(
        normalizer.tool_audits()[0].arguments_json.as_deref(),
        Some("{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}")
    );
    assert_eq!(normalizer.tool_audits()[0].truncated, Some(true));

    let result_update = normalizer.normalize(&json!({
        "type": "tool_execution_update",
        "toolCallId": "tool-update-result",
        "toolName": "bash",
        "partialResult": {"path": over_result},
    }));
    assert_eq!(result_update, empty());
    assert_eq!(
        normalizer.tool_audits()[1].result_json.as_deref(),
        Some("{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}")
    );
    assert_eq!(normalizer.tool_audits()[1].truncated, Some(true));
}

#[test]
fn pending_tools_snapshot_orders_adds_updates_and_removals() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-a",
        "toolName": "read",
        "args": {},
    }));
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-b",
        "toolName": "bash",
        "args": {"command": "true"},
    }));
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-a",
        "toolName": "edit",
        "args": {},
    }));
    assert_eq!(
        normalizer.snapshot_event(),
        SessionEvent::SessionSnapshot(SessionSnapshotPayload {
            state: SessionStatusState::Idle,
            active_message: None,
            pending_tools: vec![
                SessionPendingTool {
                    tool_call_id: "tool-a".to_string(),
                    tool_name: "edit".to_string(),
                },
                SessionPendingTool {
                    tool_call_id: "tool-b".to_string(),
                    tool_name: "bash".to_string(),
                },
            ],
        })
    );

    normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-a",
        "toolName": "edit",
        "result": "ok",
        "isError": false,
    }));
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "idle",
                "pendingTools": [{"toolCallId": "tool-b", "toolName": "bash"}],
            },
        }))
    );
}

#[test]
fn tool_arguments_at_exact_cap_are_preserved_and_over_cap_use_marker() {
    let mut normalizer = normalizer();

    let at_cap_payload = "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 11);
    let at_cap_frame = json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-args-at-cap",
        "toolName": "edit",
        "args": {"path": at_cap_payload},
    });
    let at_cap = normalizer.normalize(&at_cap_frame);
    let original_at_cap = format!(
        "{{\"path\":\"{}\"}}",
        "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 11)
    );
    assert_eq!(original_at_cap.len(), 262_144);
    assert_eq!(
        at_cap.events,
        vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "tool-args-at-cap".to_string(),
            tool_name: "edit".to_string(),
            arguments_json: original_at_cap,
            origin: ToolOrigin::BuiltIn,
        })]
    );

    let over_cap_payload = "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 10);
    let over_cap_frame = json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-args-over-cap",
        "toolName": "edit",
        "args": {"path": over_cap_payload},
    });
    let over_cap = normalizer.normalize(&over_cap_frame);
    assert_eq!(
        over_cap.events,
        vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "tool-args-over-cap".to_string(),
            tool_name: "edit".to_string(),
            arguments_json: "{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}"
                .to_string(),
            origin: ToolOrigin::BuiltIn,
        })]
    );
    let audits = normalizer.tool_audits();
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].truncated, None);
    assert_eq!(audits[1].truncated, None);
    assert_eq!(
        audits[1].arguments_json.as_deref(),
        Some("{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}")
    );
}

#[test]
fn tool_result_at_exact_cap_is_preserved_and_over_cap_sets_truncated_flag() {
    let mut normalizer = normalizer();

    let at_cap_payload = "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 11);
    let at_cap = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-result-at-cap",
        "toolName": "bash",
        "result": {"path": at_cap_payload},
        "isError": false,
    }));
    let original_at_cap = format!(
        "{{\"path\":\"{}\"}}",
        "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 11)
    );
    assert_eq!(original_at_cap.len(), 262_144);
    assert_eq!(
        at_cap.events,
        vec![SessionEvent::ToolCallFinished(SessionToolCallFinished {
            tool_call_id: "tool-result-at-cap".to_string(),
            tool_name: "bash".to_string(),
            is_error: false,
            result_json: original_at_cap,
            truncated: false,
        })]
    );

    let over_cap_payload = "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 10);
    let over_cap = normalizer.normalize(&json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-result-over-cap",
        "toolName": "bash",
        "result": {"path": over_cap_payload},
        "isError": false,
    }));
    assert_eq!(
        over_cap.events,
        vec![SessionEvent::ToolCallFinished(SessionToolCallFinished {
            tool_call_id: "tool-result-over-cap".to_string(),
            tool_name: "bash".to_string(),
            is_error: false,
            result_json: "{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}"
                .to_string(),
            truncated: true,
        })]
    );
    let audits = normalizer.tool_audits();
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].truncated, Some(false));
    assert_eq!(audits[0].is_error, Some(false));
    assert_eq!(audits[1].truncated, Some(true));
    assert_eq!(audits[1].is_error, Some(false));
}

// ---------------------------------------------------------------------------
// Turn failure, compaction, model change, and notice frames
// ---------------------------------------------------------------------------

#[test]
fn prompt_result_error_emits_turn_failed_with_typed_fields_only() {
    let mut normalizer = normalizer();
    let frame = json!({
        "type": "prompt_result",
        "id": "prompt-1",
        "agentInvoked": true,
        "status": "error",
        "error": {
            "stopReason": "error",
            "errorStatus": 429,
            "errorId": 64,
            "retryable": true,
            "errorMessage": "provider rejected request for key [redacted]",
            "rawProse": "must not be parsed or copied",
        },
        "sessionSettled": true,
    });

    let batch = normalizer.normalize(&frame);

    assert_eq!(
        batch,
        NormalizedBatch {
            events: vec![expected_event(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorStatus": 429,
                    "errorId": 64,
                    "retryable": true,
                    "errorMessage": "provider rejected request for key [redacted]",
                },
            }))],
            usage: None,
        }
    );
    let serialized = serde_json::to_string(&batch.events[0]).expect("serialize");
    assert!(!serialized.contains("rawProse"));
    assert!(!serialized.contains("must not be parsed"));
    assert_no_raw_tags(&batch);
}

#[test]
fn prompt_result_error_message_id_prefers_prompt_result_then_error() {
    let mut normalizer = normalizer();
    let top_level = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "messageId": "msg-top",
        "error": {
            "stopReason": "error",
            "messageId": "msg-error",
        },
    }));
    assert_eq!(
        top_level.events,
        vec![expected_event(json!({
            "type": "turn_failed",
            "content": {"messageId": "msg-top", "stopReason": "error"},
        }))]
    );

    let error_level = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {
            "stopReason": "error",
            "messageId": "msg-error",
        },
    }));
    assert_eq!(
        error_level.events,
        vec![expected_event(json!({
            "type": "turn_failed",
            "content": {"messageId": "msg-error", "stopReason": "error"},
        }))]
    );
}

#[test]
fn prompt_result_error_with_absent_optional_fields_leaves_them_absent() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error"},
        "sessionSettled": true,
    }));

    assert_eq!(
        batch.events,
        vec![expected_event(json!({
            "type": "turn_failed",
            "content": {"stopReason": "error"},
        }))]
    );
    let serialized = serde_json::to_value(&batch.events[0]).expect("serialize");
    let content = serialized["content"].as_object().expect("content object");
    assert_eq!(content.len(), 1);
    assert!(content.contains_key("stopReason"));
}

#[test]
fn prompt_result_error_requires_stop_reason_and_skips_malformed() {
    let mut normalizer = normalizer();
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "prompt_result",
            "status": "error",
            "error": {"errorStatus": 429},
            "sessionSettled": true,
        })),
        empty()
    );
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "prompt_result",
            "status": "error",
            "error": "not an object",
            "sessionSettled": true,
        })),
        empty()
    );
    assert_eq!(normalizer.status(), SessionStatusState::Idle);
}

#[test]
fn error_message_redacts_bearer_sk_and_registered_secret_before_capping() {
    let mut redactor = Redactor::default();
    redactor.register_secret(Secret::new("registered-secret-value"));
    let mut normalizer = SessionNormalizer::new(SESSION_ID.to_string(), redactor);
    let raw_message = format!(
        "Bearer bearer-token-1 sk-live-secret-2 registered-secret-value {}",
        "x".repeat(4_097)
    );

    let batch = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {
            "stopReason": "error",
            "errorMessage": raw_message,
        },
        "sessionSettled": true,
    }));

    let expected_prefix = "Bearer [redacted] [redacted] [redacted] ";
    let expected_message = format!(
        "{expected_prefix}{}",
        "x".repeat(4_096 - expected_prefix.len())
    );
    assert_eq!(expected_message.len(), 4_096);
    match &batch.events[0] {
        SessionEvent::TurnFailed(failed) => {
            assert_eq!(
                failed.error_message.as_deref(),
                Some(expected_message.as_str())
            );
            let message = failed.error_message.as_deref().expect("message");
            assert!(!message.contains("bearer-token-1"));
            assert!(!message.contains("sk-live-secret-2"));
            assert!(!message.contains("registered-secret-value"));
        }
        other => panic!("expected turn failed, got {other:?}"),
    }
}

#[test]
fn error_message_caps_at_4096_bytes_and_4097_and_respects_utf8_boundaries() {
    let mut normalizer = normalizer();

    let at_cap = "e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES);
    let batch_at = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error", "errorMessage": at_cap},
    }));
    match &batch_at.events[0] {
        SessionEvent::TurnFailed(failed) => {
            assert_eq!(
                failed.error_message,
                Some("e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES))
            );
        }
        other => panic!("expected turn failed, got {other:?}"),
    }

    let over_cap = "e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES + 1);
    let batch_over = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error", "errorMessage": over_cap},
    }));
    match &batch_over.events[0] {
        SessionEvent::TurnFailed(failed) => {
            let message = failed.error_message.as_deref().expect("message");
            assert_eq!(message.len(), SESSION_ERROR_MESSAGE_MAX_BYTES);
            assert_eq!(message, "e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES));
        }
        other => panic!("expected turn failed, got {other:?}"),
    }

    let utf8_raw = format!("a{}", "é".repeat(3_000));
    let batch_utf8 = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error", "errorMessage": utf8_raw},
    }));
    match &batch_utf8.events[0] {
        SessionEvent::TurnFailed(failed) => {
            let message = failed.error_message.as_deref().expect("message");
            let expected = format!("a{}", "é".repeat(2_047));
            assert_eq!(expected.len(), 4_095);
            assert_eq!(message, expected);
            assert!(message.len() <= SESSION_ERROR_MESSAGE_MAX_BYTES);
            assert!(message.is_char_boundary(message.len()));
        }
        other => panic!("expected turn failed, got {other:?}"),
    }
}

#[test]
fn auto_compaction_start_and_end_emit_context_compacted_before_status() {
    let mut normalizer = normalizer();

    let start = normalizer.normalize(&json!({
        "type": "auto_compaction_start",
        "reason": "threshold",
        "action": "snapcompact",
    }));
    assert_eq!(
        start.events,
        vec![expected_event(json!({
            "type": "session_status",
            "content": {"state": "compacting"},
        }))]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Compacting);

    let end = normalizer.normalize(&json!({
        "type": "auto_compaction_end",
        "action": "snapcompact",
        "result": {
            "summary": "Compacted context.",
            "firstKeptEntryId": "entry-1",
            "tokensBefore": 240_000,
            "tokensAfter": 96_000,
        },
        "aborted": false,
        "willRetry": false,
    }));
    assert_eq!(
        end.events,
        vec![
            expected_event(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "threshold",
                    "action": "snapcompact",
                    "tokensBefore": 240_000,
                    "tokensAfter": 96_000,
                },
            })),
            expected_event(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            })),
        ]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Idle);
    assert_no_raw_tags(&end);
    let serialized = serde_json::to_string(&end.events[0]).expect("serialize");
    assert!(!serialized.contains("Compacted context."));
    assert!(!serialized.contains("firstKeptEntryId"));
    assert!(!serialized.contains("aborted"));
}

#[test]
fn auto_compaction_end_without_start_omits_absent_reason_action_and_tokens() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "auto_compaction_end",
        "aborted": true,
    }));

    assert_eq!(
        batch.events,
        vec![expected_event(json!({
            "type": "context_compacted",
            "content": {},
        }))]
    );
    let serialized = serde_json::to_value(&batch.events[0]).expect("serialize");
    assert_eq!(serialized["content"].as_object().expect("content").len(), 0);
}

#[test]
fn auto_compaction_end_falls_back_to_start_action_and_keeps_reported_zero_tokens() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({
        "type": "auto_compaction_start",
        "reason": "overflow",
        "action": "context-full",
    }));
    let end = normalizer.normalize(&json!({
        "type": "auto_compaction_end",
        "result": {"tokensBefore": 0},
    }));

    assert_eq!(
        end.events,
        vec![
            expected_event(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "overflow",
                    "action": "context-full",
                    "tokensBefore": 0,
                },
            })),
            expected_event(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            })),
        ]
    );
    let serialized = serde_json::to_value(&end.events[0]).expect("serialize");
    assert!(serialized["content"].get("tokensAfter").is_none());
}

#[test]
fn model_changed_parses_optional_valid_thinking_level_and_ignores_invalid() {
    for (raw, expected_level) in [
        (json!("low"), Some(ThinkingLevel::Low)),
        (json!("high"), Some(ThinkingLevel::High)),
        (json!("turbo"), None),
        (json!(7), None),
        (json!(null), None),
    ] {
        let mut normalizer = normalizer();
        let batch = normalizer.normalize(&json!({
            "type": "model_changed",
            "provider": "deepseek",
            "modelId": "deepseek-v4-pro",
            "thinkingLevel": raw,
        }));
        assert_eq!(
            batch.events,
            vec![SessionEvent::ModelChanged(SessionModelChanged {
                provider: Provider::Deepseek,
                model_id: "deepseek-v4-pro".to_string(),
                thinking_level: expected_level,
            })],
            "raw thinkingLevel {raw}"
        );
        assert_no_raw_tags(&batch);
    }
}

#[test]
fn model_changed_maps_only_known_providers_and_non_empty_model_id() {
    for (provider, expected_provider) in [
        ("deepseek", Provider::Deepseek),
        ("zai", Provider::Zai),
        ("local_jev", Provider::LocalJev),
    ] {
        let mut normalizer = normalizer();
        let batch = normalizer.normalize(&json!({
            "type": "model_changed",
            "provider": provider,
            "modelId": "model-1",
        }));
        assert_eq!(
            batch.events,
            vec![SessionEvent::ModelChanged(SessionModelChanged {
                provider: expected_provider,
                model_id: "model-1".to_string(),
                thinking_level: None,
            })]
        );
        assert_no_raw_tags(&batch);
    }

    let mut normalizer = normalizer();
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "model_changed",
            "provider": "openai",
            "modelId": "gpt",
        })),
        empty()
    );
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "model_changed",
            "provider": "deepseek",
            "modelId": "",
        })),
        empty()
    );
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "model_changed",
            "provider": "deepseek",
        })),
        empty()
    );
}

#[test]
fn notice_maps_known_levels_and_requires_message() {
    for (level, expected_level) in [
        ("info", NoticeLevel::Info),
        ("warning", NoticeLevel::Warning),
        ("error", NoticeLevel::Error),
    ] {
        let mut normalizer = normalizer();
        let batch = normalizer.normalize(&json!({
            "type": "notice",
            "level": level,
            "message": "Context compaction is approaching.",
        }));
        assert_eq!(
            batch.events,
            vec![SessionEvent::Notice(SessionNotice {
                level: expected_level,
                message: "Context compaction is approaching.".to_string(),
            })]
        );
        assert_no_raw_tags(&batch);
    }

    let mut normalizer = normalizer();
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "notice",
            "level": "debug",
            "message": "unknown level",
        })),
        empty()
    );
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "notice",
            "level": "info",
        })),
        empty()
    );
    assert_eq!(
        normalizer.normalize(&json!({
            "type": "notice",
            "level": "info",
            "message": 42,
        })),
        empty()
    );
}

// ---------------------------------------------------------------------------
// Live-only deltas, steering, status machine, and snapshots
// ---------------------------------------------------------------------------

#[test]
fn live_deltas_emit_and_track_mid_turn_snapshot() {
    let mut normalizer = normalizer();
    let start = normalizer.normalize(&json!({
        "type": "turn_start",
    }));
    assert_eq!(
        start.events,
        vec![SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Busy,
        })]
    );

    let message_start = normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-active-1",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "Working on the task."}],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "timestamp": 1_766_000_000_300u64,
        },
    }));
    assert_eq!(message_start, empty());

    let tool = normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-call-active-1",
        "toolName": "bash",
        "args": {"command": "cargo test"},
    }));
    assert_eq!(tool.events.len(), 1);

    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "busy",
                "activeMessage": {
                    "messageId": "msg-active-1",
                    "blocks": [{"type": "text", "content": {"text": "Working on the task."}}],
                },
                "pendingTools": [{"toolCallId": "tool-call-active-1", "toolName": "bash"}],
            },
        }))
    );

    let thinking = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-active-1",
        "message": {
            "role": "assistant",
            "content": [{"type": "thinking", "thinking": "Check the contract "}],
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
        },
        "assistantMessageEvent": {
            "type": "thinking_delta",
            "contentIndex": 0,
            "delta": "Check the contract ",
        },
    }));
    assert_eq!(
        thinking.events,
        vec![SessionEvent::ThinkingDelta(SessionDelta {
            message_id: "msg-active-1".to_string(),
            delta: "Check the contract ".to_string(),
        })]
    );
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "busy",
                "activeMessage": {
                    "messageId": "msg-active-1",
                    "blocks": [{"type": "thinking", "content": {"thinking": "Check the contract "}}],
                },
                "pendingTools": [{"toolCallId": "tool-call-active-1", "toolName": "bash"}],
            },
        }))
    );

    let text = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-active-1",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "The test "}],
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
        },
        "assistantMessageEvent": {
            "type": "text_delta",
            "contentIndex": 1,
            "delta": "The test ",
        },
    }));
    assert_eq!(
        text.events,
        vec![SessionEvent::AssistantDelta(SessionDelta {
            message_id: "msg-active-1".to_string(),
            delta: "The test ".to_string(),
        })]
    );
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "busy",
                "activeMessage": {
                    "messageId": "msg-active-1",
                    "blocks": [{"type": "text", "content": {"text": "The test "}}],
                },
                "pendingTools": [{"toolCallId": "tool-call-active-1", "toolName": "bash"}],
            },
        }))
    );
    assert_no_raw_tags(&thinking);
    assert_no_raw_tags(&text);
}

#[test]
fn message_update_without_content_applies_delta_by_content_index() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-stream-1",
        "message": {"role": "assistant", "content": []},
    }));

    let think_a = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "thinking_delta", "contentIndex": 0, "delta": "Think "},
    }));
    assert_eq!(
        think_a.events,
        vec![SessionEvent::ThinkingDelta(SessionDelta {
            message_id: "msg-stream-1".to_string(),
            delta: "Think ".to_string(),
        })]
    );
    let think_b = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "thinking_delta", "contentIndex": 0, "delta": "more"},
    }));
    assert_eq!(
        think_b.events,
        vec![SessionEvent::ThinkingDelta(SessionDelta {
            message_id: "msg-stream-1".to_string(),
            delta: "more".to_string(),
        })]
    );

    let text_a = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 1, "delta": "Say "},
    }));
    assert_eq!(
        text_a.events,
        vec![SessionEvent::AssistantDelta(SessionDelta {
            message_id: "msg-stream-1".to_string(),
            delta: "Say ".to_string(),
        })]
    );
    let text_b = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 1, "delta": "more"},
    }));
    assert_eq!(
        text_b.events,
        vec![SessionEvent::AssistantDelta(SessionDelta {
            message_id: "msg-stream-1".to_string(),
            delta: "more".to_string(),
        })]
    );

    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {
                "state": "idle",
                "activeMessage": {
                    "messageId": "msg-stream-1",
                    "blocks": [
                        {"type": "thinking", "content": {"thinking": "Think more"}},
                        {"type": "text", "content": {"text": "Say more"}},
                    ],
                },
                "pendingTools": [],
            },
        }))
    );

    let unknown = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "toolcall_delta", "contentIndex": 0, "delta": "ignored"},
    }));
    assert_eq!(unknown, empty());
    let malformed = normalizer.normalize(&json!({
        "type": "message_update",
        "messageId": "msg-stream-1",
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0},
    }));
    assert_eq!(malformed, empty());
    let missing_id = normalizer.normalize(&json!({
        "type": "message_update",
        "assistantMessageEvent": {"type": "text_delta", "delta": "ignored"},
    }));
    assert_eq!(missing_id, empty());
}

#[test]
fn queue_update_emits_counts_without_message_bodies() {
    let mut normalizer = normalizer();
    let batch = normalizer.normalize(&json!({
        "type": "queue_update",
        "steering": ["focus on tests"],
        "followUp": ["then summarize", "and stop"],
        "liveSteered": 1,
    }));
    assert_eq!(
        batch,
        NormalizedBatch {
            events: vec![SessionEvent::SteeringUpdated(SessionSteeringUpdated {
                queued_steering: 1,
                queued_follow_up: 2,
                live_steered: 1,
            })],
            usage: None,
        }
    );
    let serialized = serde_json::to_string(&batch.events[0]).expect("serialize");
    assert!(!serialized.contains("focus on tests"));
    assert!(!serialized.contains("then summarize"));
    assert_no_raw_tags(&batch);

    let missing = normalizer.normalize(&json!({"type": "queue_update"}));
    assert_eq!(
        missing.events,
        vec![SessionEvent::SteeringUpdated(SessionSteeringUpdated {
            queued_steering: 0,
            queued_follow_up: 0,
            live_steered: 0,
        })]
    );
}

#[test]
fn status_transitions_emit_only_on_change_and_clear_on_turn_end() {
    let mut normalizer = normalizer();
    assert_eq!(normalizer.status(), SessionStatusState::Idle);
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "idle", "pendingTools": []},
        }))
    );

    let started = normalizer.normalize(&json!({"type": "agent_start"}));
    assert_eq!(
        started.events,
        vec![SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Busy,
        })]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Busy);

    let duplicate_busy = normalizer.normalize(&json!({"type": "turn_start"}));
    assert_eq!(duplicate_busy, empty());

    let compaction_start = normalizer.normalize(&json!({
        "type": "auto_compaction_start",
        "reason": "threshold",
        "action": "snapcompact",
    }));
    assert_eq!(
        compaction_start.events,
        vec![SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Compacting,
        })]
    );

    let compaction_end = normalizer.normalize(&json!({
        "type": "auto_compaction_end",
        "action": "snapcompact",
        "result": {"tokensBefore": 100, "tokensAfter": 50},
    }));
    assert_eq!(
        compaction_end.events,
        vec![
            expected_event(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "threshold",
                    "action": "snapcompact",
                    "tokensBefore": 100,
                    "tokensAfter": 50,
                },
            })),
            SessionEvent::SessionStatus(SessionStatusPayload {
                state: SessionStatusState::Busy,
            }),
        ]
    );

    normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-ending",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "Done."}]},
    }));
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-ending",
        "toolName": "read",
        "args": {"path": "README.md"},
    }));
    let ended = normalizer.normalize(&json!({"type": "turn_end"}));
    assert_eq!(
        ended.events,
        vec![SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Idle,
        })]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Idle);
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "idle", "pendingTools": []},
        }))
    );
}

#[test]
fn terminal_frames_clear_inflight_state_and_emit_idle_once() {
    for frame_type in ["turn_end", "agent_end", "session_settled"] {
        let mut normalizer = normalizer();
        normalizer.normalize(&json!({"type": "turn_start"}));
        normalizer.normalize(&json!({
            "type": "message_start",
            "messageId": "msg-terminal",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Live."}]},
        }));
        normalizer.normalize(&json!({
            "type": "tool_execution_start",
            "toolCallId": "tool-terminal",
            "toolName": "bash",
            "args": {"command": "true"},
        }));

        let first = normalizer.normalize(&json!({"type": frame_type}));
        assert_eq!(
            first.events,
            vec![SessionEvent::SessionStatus(SessionStatusPayload {
                state: SessionStatusState::Idle,
            })],
            "frame {frame_type}"
        );
        assert_eq!(
            normalizer.snapshot_event(),
            expected_event(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            })),
            "frame {frame_type}"
        );

        let second = normalizer.normalize(&json!({"type": frame_type}));
        assert_eq!(second, empty(), "frame {frame_type}");
    }
}

#[test]
fn prompt_result_session_settled_drives_busy_and_idle_transitions() {
    let mut normalizer = normalizer();
    let busy = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error"},
        "sessionSettled": false,
    }));
    assert_eq!(
        busy.events,
        vec![
            expected_event(json!({
                "type": "turn_failed",
                "content": {"stopReason": "error"},
            })),
            SessionEvent::SessionStatus(SessionStatusPayload {
                state: SessionStatusState::Busy,
            }),
        ]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Busy);

    normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-settling",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "Busy."}]},
    }));
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-settling",
        "toolName": "read",
        "args": {"path": "a"},
    }));

    let idle = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "error",
        "error": {"stopReason": "error"},
        "sessionSettled": true,
    }));
    assert_eq!(
        idle.events,
        vec![
            expected_event(json!({
                "type": "turn_failed",
                "content": {"stopReason": "error"},
            })),
            SessionEvent::SessionStatus(SessionStatusPayload {
                state: SessionStatusState::Idle,
            }),
        ]
    );
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "idle", "pendingTools": []},
        }))
    );

    let settled_again = normalizer.normalize(&json!({
        "type": "prompt_result",
        "status": "ok",
        "sessionSettled": true,
    }));
    assert_eq!(settled_again, empty());
}

#[test]
fn mark_exited_transitions_once_and_clears_inflight_state() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({"type": "turn_start"}));
    normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-exit",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "Running."}]},
    }));
    normalizer.normalize(&json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-exit",
        "toolName": "bash",
        "args": {"command": "sleep 10"},
    }));

    let events = normalizer.mark_exited();
    assert_eq!(
        events,
        vec![SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Exited,
        })]
    );
    assert_eq!(normalizer.status(), SessionStatusState::Exited);
    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "exited", "pendingTools": []},
        }))
    );
    assert_eq!(normalizer.mark_exited(), Vec::<SessionEvent>::new());
}

#[test]
fn assistant_message_end_clears_active_message_snapshot() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({
        "type": "message_start",
        "messageId": "msg-active",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "partial"}]},
    }));
    assert!(
        serde_json::to_value(normalizer.snapshot_event()).expect("snapshot")["content"]
            .get("activeMessage")
            .is_some()
    );

    normalizer.normalize(&json!({
        "type": "message_end",
        "messageId": "msg-active",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "partial"}],
            "stopReason": "stop",
        },
    }));

    assert_eq!(
        normalizer.snapshot_event(),
        expected_event(json!({
            "type": "session_snapshot",
            "content": {"state": "idle", "pendingTools": []},
        }))
    );
}

#[test]
fn unknown_and_malformed_frames_are_ignored_without_state_changes() {
    let mut normalizer = normalizer();
    normalizer.normalize(&json!({"type": "turn_start"}));
    let before = normalizer.snapshot_event();

    for frame in [
        json!({}),
        json!({"type": "unknown_frame"}),
        json!({"type": 42}),
        json!("not an object"),
        json!(null),
        json!({"type": "message_end"}),
        json!({"type": "message_end", "messageId": "m", "message": {"role": "system", "content": []}}),
        json!({"type": "message_end", "messageId": "m", "message": {"role": "assistant", "content": []}}),
        json!({"type": "tool_execution_start", "toolCallId": "t"}),
        json!({"type": "tool_execution_end", "toolCallId": "t", "toolName": "read"}),
        json!({"type": "prompt_result", "status": "error"}),
        json!({"type": "model_changed", "provider": "deepseek", "modelId": 7}),
        json!({"type": "notice", "level": "warning"}),
    ] {
        assert_eq!(normalizer.normalize(&frame), empty(), "frame {frame}");
    }
    assert_eq!(normalizer.snapshot_event(), before);
    assert_eq!(normalizer.status(), SessionStatusState::Busy);
}
