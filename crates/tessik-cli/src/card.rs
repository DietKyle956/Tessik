//! `tessik-cli card answer` flow.
//!
//! Uses the unauthenticated `/api/meta` protocol gate followed by one
//! authenticated `tessik-contract` `CommandRequest` posted to `/api/commands`.

use tessik_contract::{AnswerCard, Command, CommandRequest, CommandResponse, CommandResult};
use uuid::Uuid;

use crate::error::CliError;
use crate::protocol::HubSession;

pub(crate) fn run_answer(card_id: &str, action_id: &str) -> Result<String, CliError> {
    let command = Command::AnswerCard(AnswerCard {
        card_id: card_id.to_string(),
        action_id: action_id.to_string(),
        answers: None,
    });
    let response = send_command(command)?;
    match response.result {
        CommandResult::CardAnswered(result) => Ok(format!(
            "{}: answered {}\n",
            result.card_id, result.resolution_id
        )),
        _ => Err(CliError::InvalidResponse),
    }
}

fn send_command(command: Command) -> Result<CommandResponse, CliError> {
    let session = HubSession::connect()?;

    let command_id = Uuid::now_v7().to_string();
    let request = CommandRequest {
        command_id: command_id.clone(),
        command,
    };
    let body = serde_json::to_vec(&request).map_err(|_| CliError::InvalidResponse)?;

    let decoded = session.post_command(&body)?;
    if decoded.command_id != command_id {
        return Err(CliError::InvalidResponse);
    }
    Ok(decoded)
}
