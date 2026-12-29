//! `tessik-cli card answer` flow.
//!
//! Uses the unauthenticated `/api/meta` protocol gate followed by one
//! authenticated `tessik-contract` `CommandRequest` posted to `/api/commands`.

use tessik_contract::{AnswerCard, Command, CommandResult};

use crate::error::CliError;
use crate::protocol::send_command;

pub(crate) fn run_answer(card_id: &str, action_id: &str) -> Result<String, CliError> {
    let command = Command::AnswerCard(AnswerCard {
        card_id: card_id.to_string(),
        action_id: action_id.to_string(),
        answers: None,
    });
    send_command(command, |result| match result {
        CommandResult::CardAnswered(result) => Some(format!(
            "{}: answered {}\n",
            result.card_id, result.resolution_id
        )),
        _ => None,
    })
}
