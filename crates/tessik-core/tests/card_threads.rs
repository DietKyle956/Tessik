use std::collections::BTreeSet;
use std::path::PathBuf;

use tessik_contract::{
    ACTIVITY_VISIBLE_EVENT_TYPES, CARD_MESSAGE_BODY_MAX_BYTES, CardAuthor, EVENT_CARD_ANSWERED,
    EVENT_CARD_CREATED, EVENT_CARD_READ, EVENT_CARD_REPLIED, EVENT_CARD_REVISED,
    EVENT_CARD_WITHDRAWN, EVENT_HUB_NAME_SET, EVENT_SESSION_RENEWED, EVENT_TURN_CUTOFF_DISMISSED,
    EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED,
};
use tessik_core::{
    CardAuthorScope, CardReplyView, CardValidationError, DEFAULT_CARD_MESSAGES_LIMIT,
    MAX_CARD_MESSAGES_LIMIT, is_activity_visible_event, is_card_unread, new_card_message_id,
    plan_card_author_reply, validate_card_message_body,
};
use uuid::Uuid;

const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures")
        .join(name)
}

fn fixture_event_type(name: &str) -> String {
    let raw = std::fs::read_to_string(fixture_path(name)).expect("read fixture");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("parse fixture JSON");
    value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .expect("fixture event type")
        .to_string()
}

#[test]
fn activity_visibility_matches_contract_visible_set_and_fixtures() {
    assert_eq!(
        ACTIVITY_VISIBLE_EVENT_TYPES,
        &[
            EVENT_CARD_CREATED,
            EVENT_CARD_ANSWERED,
            EVENT_CARD_WITHDRAWN,
            EVENT_TURN_CUTOFF_OPENED,
            EVENT_TURN_CUTOFF_RESOLVED,
            EVENT_TURN_CUTOFF_DISMISSED,
        ]
    );

    for visible in [
        "card_created_event.json",
        "card_answered_event.json",
        "card_withdrawn_event.json",
        "turn_cutoff_opened_event.json",
        "turn_cutoff_resolved_event.json",
        "turn_cutoff_dismissed_event.json",
    ] {
        let event_type = fixture_event_type(visible);
        assert!(
            is_activity_visible_event(&event_type),
            "{event_type} from {visible} must be Activity-visible"
        );
    }

    for excluded in [
        "card_revised_event.json",
        "card_replied_event.json",
        "card_read_event.json",
        "hub_name_set_event.json",
        "session_renewed_event.json",
        "session_renewed_resume_failure_event.json",
    ] {
        let event_type = fixture_event_type(excluded);
        assert!(
            !is_activity_visible_event(&event_type),
            "{event_type} from {excluded} must stay out of Activity"
        );
    }

    assert_eq!(EVENT_CARD_REVISED, "card_revised");
    assert_eq!(EVENT_CARD_REPLIED, "card_replied");
    assert_eq!(EVENT_CARD_READ, "card_read");
    assert_eq!(EVENT_HUB_NAME_SET, "hub_name_set");
    assert_eq!(EVENT_SESSION_RENEWED, "session_renewed");
    assert_eq!(EVENT_TURN_CUTOFF_OPENED, "turn_cutoff_opened");
    assert_eq!(EVENT_TURN_CUTOFF_RESOLVED, "turn_cutoff_resolved");
    assert_eq!(EVENT_TURN_CUTOFF_DISMISSED, "turn_cutoff_dismissed");

    for unknown in ["", "unknown_event", "task_created", "card_read "] {
        assert!(!is_activity_visible_event(unknown));
    }
}

#[test]
fn card_message_body_bounds_are_enforced_and_body_is_preserved_verbatim() {
    assert_eq!(
        validate_card_message_body(""),
        Err(CardValidationError::EmptyCardMessageBody)
    );
    assert_eq!(
        validate_card_message_body("  \n\t\r "),
        Err(CardValidationError::EmptyCardMessageBody)
    );
    assert_eq!(
        CardValidationError::EmptyCardMessageBody.message(),
        "card message body must not be empty"
    );

    let exact = "a".repeat(CARD_MESSAGE_BODY_MAX_BYTES);
    assert_eq!(exact.len(), 8_192);
    validate_card_message_body(&exact).expect("8192-byte body is the inclusive bound");

    let multibyte = "é".repeat(CARD_MESSAGE_BODY_MAX_BYTES / 2);
    assert_eq!(multibyte.chars().count(), 4_096);
    validate_card_message_body(&multibyte).expect("multibyte body at byte bound");

    let too_long = "a".repeat(CARD_MESSAGE_BODY_MAX_BYTES + 1);
    assert_eq!(
        validate_card_message_body(&too_long),
        Err(CardValidationError::CardMessageBodyTooLong)
    );
    assert_eq!(
        CardValidationError::CardMessageBodyTooLong.message(),
        "card message body is too long"
    );

    let multibyte_too_long = format!("{multibyte}é");
    assert_eq!(multibyte_too_long.len(), CARD_MESSAGE_BODY_MAX_BYTES + 2);
    assert_eq!(
        validate_card_message_body(&multibyte_too_long),
        Err(CardValidationError::CardMessageBodyTooLong)
    );

    let padded = "  keep leading and trailing whitespace  ";
    validate_card_message_body(padded).expect("non-empty padded body is accepted");
}

#[test]
fn card_message_limit_constants_and_id_helper_are_stable() {
    assert_eq!(DEFAULT_CARD_MESSAGES_LIMIT, 50);
    assert_eq!(MAX_CARD_MESSAGES_LIMIT, 200);

    let mut seen = BTreeSet::new();
    for _ in 0..64 {
        let id = new_card_message_id();
        let parsed = Uuid::parse_str(&id).expect("message id parses as UUID");
        assert_eq!(parsed.get_version_num(), 7);
        assert_eq!(parsed.get_variant(), uuid::Variant::RFC4122);
        assert!(seen.insert(id), "message ids must be unique");
    }
}

#[test]
fn unread_is_derived_from_absent_read_at() {
    assert!(is_card_unread(None));
    assert!(!is_card_unread(Some(0)));
    assert!(!is_card_unread(Some(1_790_000_000_000)));
}

#[test]
fn author_reply_is_allowed_for_card_authors() {
    let mind = CardAuthorScope::Mind;
    plan_card_author_reply(
        CardReplyView {
            author: CardAuthor::Mind,
            task_id: None,
            drone_id: None,
        },
        &mind,
        "Mind reply",
    )
    .expect("Mind may reply to its own card");

    let drone = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    plan_card_author_reply(
        CardReplyView {
            author: CardAuthor::Drone,
            task_id: Some(TASK_ID),
            drone_id: Some(DRONE_ID),
        },
        &drone,
        "Drone reply",
    )
    .expect("Drone may reply to its own scoped card");
}

#[test]
fn author_reply_refuses_non_authors_host_scope_and_invalid_bodies() {
    let mind = CardAuthorScope::Mind;
    let card = CardReplyView {
        author: CardAuthor::Mind,
        task_id: None,
        drone_id: None,
    };
    assert_eq!(
        plan_card_author_reply(card, &CardAuthorScope::Host, "Host reply"),
        Err(CardValidationError::AgentAuthorRequired)
    );
    assert_eq!(
        plan_card_author_reply(
            CardReplyView {
                author: CardAuthor::Drone,
                task_id: Some(TASK_ID),
                drone_id: Some(DRONE_ID),
            },
            &mind,
            "Wrong author",
        ),
        Err(CardValidationError::NotCardAuthor)
    );
    let drone = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    assert_eq!(
        plan_card_author_reply(
            CardReplyView {
                author: CardAuthor::Drone,
                task_id: Some(TASK_ID),
                drone_id: Some("0190d8f0-0000-7000-8000-000000000099"),
            },
            &drone,
            "Wrong scope",
        ),
        Err(CardValidationError::InvalidDroneScope)
    );
    assert_eq!(
        plan_card_author_reply(card, &mind, "   "),
        Err(CardValidationError::EmptyCardMessageBody)
    );

    let agent_scope_card = CardReplyView {
        author: CardAuthor::Host,
        ..card
    };
    assert_eq!(
        plan_card_author_reply(
            agent_scope_card,
            &CardAuthorScope::Mind,
            "Not the host card author",
        ),
        Err(CardValidationError::NotCardAuthor)
    );

    let host_author_scope = CardAuthorScope::Host;
    let host_card = CardReplyView {
        author: CardAuthor::Host,
        ..card
    };
    assert_eq!(
        plan_card_author_reply(host_card, &host_author_scope, "Host scope"),
        Err(CardValidationError::AgentAuthorRequired)
    );
}
