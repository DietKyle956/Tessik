//! Integration tests for the app-owned normalized Session transcript writer.

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use serde_json::json;
    use tessik_agent::launch::{
        LaunchError, SessionPaths, append_transcript_event, append_transcript_events,
        is_persisted_transcript_event,
    };
    use tessik_contract::SessionEvent;

    fn event_from_json(value: serde_json::Value) -> SessionEvent {
        serde_json::from_value(value).expect("valid SessionEvent fixture")
    }

    fn paths_with_sessions_parent(tessik_home: &Path, session_id: &str) -> SessionPaths {
        let sessions = tessik_home.join("sessions");
        fs::create_dir_all(&sessions).expect("create sessions dir");
        fs::set_permissions(tessik_home, fs::Permissions::from_mode(0o700))
            .expect("tessik home mode");
        fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).expect("sessions mode");
        SessionPaths::for_session(tessik_home, session_id).expect("session paths")
    }

    fn persisted_events() -> Vec<SessionEvent> {
        vec![
            event_from_json(json!({
                "type": "user_message",
                "content": {"messageId": "msg-1", "text": "hello", "steering": false}
            })),
            event_from_json(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-2",
                    "blocks": [
                        {"type": "thinking", "content": {"thinking": "considering"}},
                        {"type": "text", "content": {"text": "done"}}
                    ],
                    "stopReason": "end_turn",
                    "usage": {
                        "inputTokens": 11,
                        "outputTokens": 7,
                        "cacheReadTokens": 0,
                        "cacheWriteTokens": 0,
                        "totalTokens": 18
                    }
                }
            })),
            event_from_json(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-1",
                    "toolName": "read",
                    "argumentsJson": "{\"path\":\"README.md\"}",
                    "origin": "built_in"
                }
            })),
            event_from_json(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-1",
                    "toolName": "read",
                    "isError": false,
                    "resultJson": "{\"ok\":true}",
                    "truncated": false
                }
            })),
            event_from_json(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorStatus": 500,
                    "errorId": 7,
                    "retryable": true,
                    "errorMessage": "upstream failed"
                }
            })),
            event_from_json(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "auto",
                    "action": "compact",
                    "tokensBefore": 100,
                    "tokensAfter": 50
                }
            })),
            event_from_json(json!({
                "type": "model_changed",
                "content": {"provider": "deepseek", "modelId": "deepseek-v4-flash"}
            })),
            event_from_json(json!({
                "type": "model_changed",
                "content": {
                    "provider": "zai",
                    "modelId": "glm-5.3-flashx",
                    "thinkingLevel": "high"
                }
            })),
            event_from_json(json!({
                "type": "notice",
                "content": {"level": "warning", "message": "heads up"}
            })),
        ]
    }

    fn live_only_events() -> Vec<SessionEvent> {
        vec![
            event_from_json(json!({
                "type": "assistant_delta",
                "content": {"messageId": "msg-2", "delta": "chunk"}
            })),
            event_from_json(json!({
                "type": "thinking_delta",
                "content": {"messageId": "msg-2", "delta": "thought"}
            })),
            event_from_json(json!({
                "type": "steering_updated",
                "content": {"queuedSteering": 1, "queuedFollowUp": 2, "liveSteered": 3}
            })),
            event_from_json(json!({
                "type": "session_status",
                "content": {"state": "busy"}
            })),
            event_from_json(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []}
            })),
            event_from_json(json!({
                "type": "process_exited",
                "content": {"exitCode": 7}
            })),
        ]
    }

    #[test]
    fn persisted_user_message_appends_jsonl_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-transcript");
        let event = event_from_json(json!({
            "type": "user_message",
            "content": {"messageId": "msg-1", "text": "hello", "steering": false}
        }));

        assert!(is_persisted_transcript_event(&event));
        assert!(append_transcript_event(&paths, &event).expect("append transcript"));

        let contents = fs::read_to_string(&paths.transcript_path).expect("read transcript");
        assert_eq!(contents.matches('\n').count(), 1);
        let line = contents.strip_suffix('\n').expect("trailing newline");
        assert!(!line.contains('\n'));
        let round_trip: SessionEvent = serde_json::from_str(line).expect("parse event line");
        assert_eq!(round_trip, event);
        assert_eq!(
            contents,
            format!(
                "{}\n",
                serde_json::to_string(&event).expect("serialize fixture")
            )
        );
    }

    #[test]
    fn classification_matches_persisted_and_live_only_variants() {
        for event in persisted_events() {
            assert!(
                is_persisted_transcript_event(&event),
                "persisted variant misclassified: {event:?}"
            );
        }
        for event in live_only_events() {
            assert!(
                !is_persisted_transcript_event(&event),
                "live-only variant misclassified: {event:?}"
            );
        }
    }

    #[test]
    fn live_only_events_return_false_without_touching_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-live");

        for event in live_only_events() {
            assert!(!append_transcript_event(&paths, &event).expect("live-only append"));
        }

        assert!(!paths.session_root.exists());
        assert!(!paths.transcript_path.exists());
    }

    #[test]
    fn missing_session_tree_is_created_with_owner_only_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("fresh-tessik-state");
        let paths = SessionPaths::for_session(&tessik_home, "sess-fresh").expect("session paths");
        let event = persisted_events().remove(0);

        assert!(append_transcript_event(&paths, &event).expect("append creates tree"));

        assert_eq!(
            fs::symlink_metadata(&paths.session_root)
                .expect("stat session root")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::symlink_metadata(&paths.transcript_path)
                .expect("stat transcript")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let contents = fs::read_to_string(&paths.transcript_path).expect("read transcript");
        assert_eq!(
            contents,
            format!(
                "{}\n",
                serde_json::to_string(&event).expect("serialize event")
            )
        );
    }

    #[test]
    fn all_persisted_events_append_in_order_as_parseable_jsonl() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-order");
        let events = persisted_events();

        for event in &events {
            assert!(append_transcript_event(&paths, event).expect("append persisted event"));
        }

        let contents = fs::read_to_string(&paths.transcript_path).expect("read transcript");
        let expected = events
            .iter()
            .map(|event| {
                format!(
                    "{}\n",
                    serde_json::to_string(event).expect("serialize event")
                )
            })
            .collect::<String>();
        assert_eq!(contents, expected);

        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), events.len());
        for (line, event) in lines.iter().zip(&events) {
            let parsed: SessionEvent = serde_json::from_str(line).expect("parse transcript line");
            assert_eq!(&parsed, event);
        }

        let root_meta = fs::symlink_metadata(&paths.session_root).expect("stat session root");
        assert!(root_meta.is_dir());
        assert_eq!(root_meta.permissions().mode() & 0o777, 0o700);
        let file_meta = fs::symlink_metadata(&paths.transcript_path).expect("stat transcript");
        assert!(file_meta.is_file());
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn existing_transcript_content_is_preserved_and_modes_are_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-preserve");
        fs::create_dir(&paths.session_root).expect("create session root");
        fs::set_permissions(&paths.session_root, fs::Permissions::from_mode(0o755))
            .expect("loose session root mode");
        let prefix = b"{\"event\":\"preexisting\"}\n";
        fs::write(&paths.transcript_path, prefix).expect("write existing transcript");
        fs::set_permissions(&paths.transcript_path, fs::Permissions::from_mode(0o644))
            .expect("loose transcript mode");

        let notice = persisted_events()
            .into_iter()
            .find(|event| matches!(event, SessionEvent::Notice(_)))
            .expect("notice fixture");
        assert!(append_transcript_event(&paths, &notice).expect("append notice"));

        let mut expected = prefix.to_vec();
        expected.extend_from_slice(
            format!(
                "{}\n",
                serde_json::to_string(&notice).expect("serialize notice")
            )
            .as_bytes(),
        );
        assert_eq!(
            fs::read(&paths.transcript_path).expect("read transcript"),
            expected
        );

        let root_meta = fs::symlink_metadata(&paths.session_root).expect("stat session root");
        assert_eq!(root_meta.permissions().mode() & 0o777, 0o700);
        let file_meta = fs::symlink_metadata(&paths.transcript_path).expect("stat transcript");
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn symlink_transcript_is_refused_without_touching_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-symlink");
        fs::create_dir(&paths.session_root).expect("create session root");
        let target = dir.path().join("outside-transcript.jsonl");
        fs::write(&target, b"{\"keep\":true}\n").expect("write symlink target");
        symlink(&target, &paths.transcript_path).expect("create transcript symlink");

        let event = persisted_events().remove(0);
        let error = append_transcript_event(&paths, &event).expect_err("symlink refused");
        match error {
            LaunchError::UnsafePath { path, reason } => {
                assert_eq!(path, paths.transcript_path);
                assert_eq!(reason, "a symlink");
            }
            other => panic!("unexpected error for symlink transcript: {other:?}"),
        }
        assert_eq!(
            fs::read(&target).expect("read symlink target"),
            b"{\"keep\":true}\n"
        );
    }

    #[test]
    fn batch_append_writes_persisted_events_in_order_skips_live_only_and_preserves_existing_content()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-state");
        let paths = paths_with_sessions_parent(&tessik_home, "sess-batch");
        fs::create_dir(&paths.session_root).expect("create session root");
        fs::set_permissions(&paths.session_root, fs::Permissions::from_mode(0o755))
            .expect("loose session root mode");
        let prefix = b"{\"event\":\"preexisting\"}\n";
        fs::write(&paths.transcript_path, prefix).expect("write existing transcript");
        fs::set_permissions(&paths.transcript_path, fs::Permissions::from_mode(0o644))
            .expect("loose transcript mode");

        let mut events = Vec::new();
        let user = persisted_events().remove(0);
        let notice = persisted_events()
            .into_iter()
            .find(|event| matches!(event, SessionEvent::Notice(_)))
            .expect("notice fixture");
        let live = live_only_events();
        events.push(user.clone());
        events.push(live[0].clone());
        events.push(notice.clone());
        events.push(live[1].clone());
        events.push(live[3].clone());

        let written = append_transcript_events(&paths, &events).expect("append batch");
        assert_eq!(written, 2);

        let mut expected = prefix.to_vec();
        for event in [&user, &notice] {
            let mut line = serde_json::to_string(event).expect("serialize event");
            line.push('\n');
            expected.extend_from_slice(line.as_bytes());
        }
        assert_eq!(
            fs::read(&paths.transcript_path).expect("read transcript"),
            expected
        );
        let root_meta = fs::symlink_metadata(&paths.session_root).expect("stat session root");
        assert_eq!(root_meta.permissions().mode() & 0o777, 0o700);
        let file_meta = fs::symlink_metadata(&paths.transcript_path).expect("stat transcript");
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn batch_append_of_live_only_events_touches_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("fresh-tessik-state");
        let paths =
            SessionPaths::for_session(&tessik_home, "sess-batch-live").expect("session paths");

        assert_eq!(
            append_transcript_events(&paths, &live_only_events()).expect("live-only batch"),
            0
        );
        assert!(!paths.session_root.exists());
        assert!(!paths.transcript_path.exists());
    }
}
