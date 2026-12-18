use std::error::Error;

use tessik_core::{CommandValidationError, validate_command_id, validate_hub_name};

#[test]
fn validate_command_id_accepts_non_empty_value() {
    assert_eq!(validate_command_id("cmd-123"), Ok(()));
}

#[test]
fn validate_command_id_rejects_empty_value() {
    assert_eq!(
        validate_command_id(""),
        Err(CommandValidationError::EmptyCommandId)
    );
}

#[test]
fn validate_command_id_rejects_whitespace_only_value() {
    assert_eq!(
        validate_command_id("   "),
        Err(CommandValidationError::EmptyCommandId)
    );
}

#[test]
fn validate_hub_name_accepts_non_empty_value() {
    assert_eq!(validate_hub_name("local-hub"), Ok(()));
}

#[test]
fn validate_hub_name_rejects_empty_value() {
    assert_eq!(
        validate_hub_name(""),
        Err(CommandValidationError::EmptyHubName)
    );
}

#[test]
fn validate_hub_name_rejects_whitespace_only_value() {
    assert_eq!(
        validate_hub_name("   "),
        Err(CommandValidationError::EmptyHubName)
    );
}

#[test]
fn command_validation_error_messages_are_exact() {
    assert_eq!(
        CommandValidationError::EmptyCommandId.message(),
        "commandId must not be empty"
    );
    assert_eq!(
        CommandValidationError::EmptyHubName.message(),
        "hub name must not be empty"
    );
}

#[test]
fn command_validation_error_display_matches_message() {
    assert_eq!(
        CommandValidationError::EmptyCommandId.to_string(),
        "commandId must not be empty"
    );
    assert_eq!(
        CommandValidationError::EmptyHubName.to_string(),
        "hub name must not be empty"
    );
}

#[test]
fn command_validation_error_implements_error() {
    let error: &dyn Error = &CommandValidationError::EmptyCommandId;
    assert_eq!(error.to_string(), "commandId must not be empty");
}
