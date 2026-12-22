//! Typed RPC failures with stable, payload-free messages.

use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;

use crate::rpc::protocol::{
    ABORT_FRAME_TYPE, COMPACT_FRAME_TYPE, FOLLOW_UP_FRAME_TYPE, GET_STATE_FRAME_TYPE,
    NEGOTIATE_PROTOCOL_FRAME_TYPE, PROMPT_FRAME_TYPE, SET_HOST_TOOLS_FRAME_TYPE,
    SET_MODEL_FRAME_TYPE, SET_THINKING_LEVEL_FRAME_TYPE, STEER_FRAME_TYPE,
};

/// Reason an `rpc_chunk` frame or chunk sequence was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkErrorReason {
    MissingField,
    InvalidField,
    InvalidBase64,
    UnexpectedIndex,
    TotalMismatch,
    ConflictingCountFields,
    ChunkTooLarge,
    NestedChunk,
    Incomplete,
    TooManyReassemblies,
}

impl fmt::Display for ChunkErrorReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField => formatter.write_str("rpc_chunk frame is missing a field"),
            Self::InvalidField => formatter.write_str("rpc_chunk frame has an invalid field"),
            Self::InvalidBase64 => formatter.write_str("rpc_chunk data is not valid base64"),
            Self::UnexpectedIndex => formatter.write_str("rpc_chunk index is out of sequence"),
            Self::TotalMismatch => {
                formatter.write_str("rpc_chunk total does not match earlier chunks")
            }
            Self::ConflictingCountFields => {
                formatter.write_str("rpc_chunk total and count disagree")
            }
            Self::ChunkTooLarge => {
                formatter.write_str("rpc_chunk decoded payload exceeds the chunk limit")
            }
            Self::NestedChunk => formatter.write_str("reassembled payload is a nested rpc_chunk"),
            Self::Incomplete => {
                formatter.write_str("rpc_chunk sequence ended before all chunks arrived")
            }
            Self::TooManyReassemblies => {
                formatter.write_str("maximum concurrent rpc_chunk reassemblies reached")
            }
        }
    }
}

impl std::error::Error for ChunkErrorReason {}

/// Typed failure while decoding framed JSONL output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramingFailure {
    OversizeFrame {
        limit_bytes: usize,
        observed_bytes: usize,
    },
    OversizeCommand {
        limit_bytes: usize,
        observed_bytes: usize,
    },
    MalformedJson,
    MalformedFrame,
    IncompleteFrame,
    InvalidChunk {
        reason: ChunkErrorReason,
    },
    ReassembledCapExceeded {
        limit_bytes: usize,
        observed_bytes: usize,
    },
    FrameError,
}

impl fmt::Display for FramingFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OversizeFrame {
                limit_bytes,
                observed_bytes,
            } => write!(
                formatter,
                "frame of {observed_bytes} bytes exceeds the {limit_bytes} byte limit"
            ),
            Self::OversizeCommand {
                limit_bytes,
                observed_bytes,
            } => write!(
                formatter,
                "command of {observed_bytes} bytes exceeds the {limit_bytes} byte limit"
            ),
            Self::MalformedJson => formatter.write_str("frame is not valid JSON"),
            Self::MalformedFrame => {
                formatter.write_str("frame is not an object with a string type")
            }
            Self::IncompleteFrame => formatter.write_str("stream ended with an incomplete frame"),
            Self::InvalidChunk { reason } => write!(formatter, "invalid rpc_chunk frame: {reason}"),
            Self::ReassembledCapExceeded {
                limit_bytes,
                observed_bytes,
            } => write!(
                formatter,
                "reassembled payload of {observed_bytes} bytes exceeds the {limit_bytes} byte limit"
            ),
            Self::FrameError => formatter.write_str("child reported an rpc_frame_error"),
        }
    }
}

impl std::error::Error for FramingFailure {}

/// Direction of a bounded RPC queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueDirection {
    Inbound,
    Outbound,
}

impl fmt::Display for QueueDirection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inbound => formatter.write_str("inbound"),
            Self::Outbound => formatter.write_str("outbound"),
        }
    }
}

/// Control command kind used in timeout failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandKind {
    NegotiateProtocol,
    GetState,
    SetHostTools,
    Abort,
    Prompt,
    Steer,
    FollowUp,
    Compact,
    SetModel,
    SetThinkingLevel,
    Other(String),
}

impl CommandKind {
    pub fn from_command_type(command_type: &str) -> Self {
        match command_type {
            NEGOTIATE_PROTOCOL_FRAME_TYPE => Self::NegotiateProtocol,
            GET_STATE_FRAME_TYPE => Self::GetState,
            SET_HOST_TOOLS_FRAME_TYPE => Self::SetHostTools,
            ABORT_FRAME_TYPE => Self::Abort,
            PROMPT_FRAME_TYPE => Self::Prompt,
            STEER_FRAME_TYPE => Self::Steer,
            FOLLOW_UP_FRAME_TYPE => Self::FollowUp,
            COMPACT_FRAME_TYPE => Self::Compact,
            SET_MODEL_FRAME_TYPE => Self::SetModel,
            SET_THINKING_LEVEL_FRAME_TYPE => Self::SetThinkingLevel,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn command_type(&self) -> &str {
        match self {
            Self::NegotiateProtocol => NEGOTIATE_PROTOCOL_FRAME_TYPE,
            Self::GetState => GET_STATE_FRAME_TYPE,
            Self::SetHostTools => SET_HOST_TOOLS_FRAME_TYPE,
            Self::Abort => ABORT_FRAME_TYPE,
            Self::Prompt => PROMPT_FRAME_TYPE,
            Self::Steer => STEER_FRAME_TYPE,
            Self::FollowUp => FOLLOW_UP_FRAME_TYPE,
            Self::Compact => COMPACT_FRAME_TYPE,
            Self::SetModel => SET_MODEL_FRAME_TYPE,
            Self::SetThinkingLevel => SET_THINKING_LEVEL_FRAME_TYPE,
            Self::Other(other) => other,
        }
    }
}

impl fmt::Display for CommandKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NegotiateProtocol => formatter.write_str(NEGOTIATE_PROTOCOL_FRAME_TYPE),
            Self::GetState => formatter.write_str(GET_STATE_FRAME_TYPE),
            Self::SetHostTools => formatter.write_str(SET_HOST_TOOLS_FRAME_TYPE),
            Self::Abort => formatter.write_str(ABORT_FRAME_TYPE),
            Self::Prompt => formatter.write_str(PROMPT_FRAME_TYPE),
            Self::Steer => formatter.write_str(STEER_FRAME_TYPE),
            Self::FollowUp => formatter.write_str(FOLLOW_UP_FRAME_TYPE),
            Self::Compact => formatter.write_str(COMPACT_FRAME_TYPE),
            Self::SetModel => formatter.write_str(SET_MODEL_FRAME_TYPE),
            Self::SetThinkingLevel => formatter.write_str(SET_THINKING_LEVEL_FRAME_TYPE),
            Self::Other(_) => formatter.write_str("unknown command"),
        }
    }
}

/// Stage of the mandatory RPC v2 open handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeStage {
    Ready,
    NegotiateProtocol,
    GetState,
    SetHostTools,
}

impl fmt::Display for HandshakeStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready => formatter.write_str("ready"),
            Self::NegotiateProtocol => formatter.write_str("negotiate_protocol"),
            Self::GetState => formatter.write_str("get_state"),
            Self::SetHostTools => formatter.write_str("set_host_tools"),
        }
    }
}

/// Typed reason a host tool definition failed wire-shape validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidToolDefinitionReason {
    NotObject,
    MissingName,
    NameNotString,
    EmptyName,
    DuplicateName { name: String },
    MissingDescription,
    DescriptionNotString,
    MissingParameters,
    ParametersNotObject,
}

impl fmt::Display for InvalidToolDefinitionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotObject => formatter.write_str("definition is not a JSON object"),
            Self::MissingName => formatter.write_str("missing name"),
            Self::NameNotString => formatter.write_str("name is not a string"),
            Self::EmptyName => formatter.write_str("name is empty"),
            Self::DuplicateName { name } => write!(formatter, "duplicate name `{name}`"),
            Self::MissingDescription => formatter.write_str("missing description"),
            Self::DescriptionNotString => formatter.write_str("description is not a string"),
            Self::MissingParameters => formatter.write_str("missing parameters"),
            Self::ParametersNotObject => formatter.write_str("parameters is not a JSON object"),
        }
    }
}

impl std::error::Error for InvalidToolDefinitionReason {}

/// Typed reason a host tool surface payload failed wire-shape validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidSurfaceReason {
    ToolNamesNotArray,
    ToolNamesEntryNotString,
    DumpToolsNotArray,
    DumpToolsEntryNotObject,
    DumpToolsMissingName,
    DumpToolsSchemaHashNotString,
    SessionFileNotNonEmptyString,
}

impl fmt::Display for InvalidSurfaceReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ToolNamesNotArray => {
                formatter.write_str("set_host_tools result toolNames is not an array")
            }
            Self::ToolNamesEntryNotString => {
                formatter.write_str("toolNames contains a non-string entry")
            }
            Self::DumpToolsNotArray => {
                formatter.write_str("get_state result dumpTools is not an array")
            }
            Self::DumpToolsEntryNotObject => {
                formatter.write_str("dumpTools entry is not an object")
            }
            Self::DumpToolsMissingName => {
                formatter.write_str("dumpTools entry is missing a string name")
            }
            Self::DumpToolsSchemaHashNotString => {
                formatter.write_str("dumpTools entry schemaHash is not a string")
            }
            Self::SessionFileNotNonEmptyString => {
                formatter.write_str("get_state result sessionFile is not a non-empty string")
            }
        }
    }
}

impl std::error::Error for InvalidSurfaceReason {}

/// Typed detail for an open-handshake capability or tool-surface mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityMismatchDetail {
    MissingTool {
        name: String,
    },
    UnexpectedBuiltin {
        name: String,
    },
    DuplicateTool {
        name: String,
    },
    ToolNamesMismatch {
        expected: Vec<String>,
        actual: Vec<String>,
    },
    SchemaHashMismatch {
        tool: String,
        expected: String,
        actual: Option<String>,
    },
    InvalidSurface {
        reason: InvalidSurfaceReason,
    },
    InvalidToolDefinition {
        reason: InvalidToolDefinitionReason,
    },
}

impl fmt::Display for CapabilityMismatchDetail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTool { name } => write!(formatter, "missing tool `{name}`"),
            Self::UnexpectedBuiltin { name } => {
                write!(formatter, "unexpected built-in tool `{name}`")
            }
            Self::DuplicateTool { name } => write!(formatter, "duplicate tool `{name}`"),
            Self::ToolNamesMismatch { expected, actual } => {
                write!(
                    formatter,
                    "tool names mismatch: expected {expected:?}, got {actual:?}"
                )
            }
            Self::SchemaHashMismatch {
                tool,
                expected,
                actual,
            } => match actual {
                Some(actual) => write!(
                    formatter,
                    "schema hash mismatch for tool `{tool}`: expected {expected}, got {actual}"
                ),
                None => write!(
                    formatter,
                    "schema hash mismatch for tool `{tool}`: expected {expected}, got none"
                ),
            },
            Self::InvalidSurface { reason } => write!(formatter, "invalid tool surface: {reason}"),
            Self::InvalidToolDefinition { reason } => {
                write!(formatter, "invalid host tool definition: {reason}")
            }
        }
    }
}

impl std::error::Error for CapabilityMismatchDetail {}

/// Typed protocol handshake failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolFailure {
    ReadyProtocolVersion { expected: u32, actual: Option<u32> },
    ReadySupportedVersions { required: u32 },
    NegotiationRefused,
    ControlRefused { command: &'static str },
}

impl fmt::Display for ProtocolFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadyProtocolVersion { expected, actual } => match actual {
                Some(actual) => write!(
                    formatter,
                    "ready protocol version {actual} does not match required {expected}"
                ),
                None => write!(
                    formatter,
                    "ready frame is missing required protocol version {expected}"
                ),
            },
            Self::ReadySupportedVersions { required } => write!(
                formatter,
                "ready frame does not advertise required protocol version {required}"
            ),
            Self::NegotiationRefused => formatter.write_str("protocol negotiation refused"),
            Self::ControlRefused { command } => {
                write!(formatter, "control command {command} refused")
            }
        }
    }
}

impl std::error::Error for ProtocolFailure {}

/// Typed RPC failure surfaced to callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcFailure {
    Framing(FramingFailure),
    QueueOverflow {
        direction: QueueDirection,
    },
    CommandTimeout {
        command: CommandKind,
        timeout: Duration,
    },
    ProcessExited {
        code: Option<i32>,
    },
    Io {
        kind: ErrorKind,
    },
    Disposed,
    CapabilityMismatch {
        detail: CapabilityMismatchDetail,
    },
    Protocol {
        failure: ProtocolFailure,
    },
    HandshakeTimeout {
        stage: HandshakeStage,
        timeout: Duration,
    },
}

impl fmt::Display for RpcFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Framing(failure) => write!(formatter, "framing failure: {failure}"),
            Self::QueueOverflow { direction } => {
                write!(formatter, "{direction} queue overflow")
            }
            Self::CommandTimeout { command, timeout } => {
                write!(formatter, "command {command} timed out after {timeout:?}")
            }
            Self::ProcessExited { code: Some(code) } => {
                write!(formatter, "process exited with code {code}")
            }
            Self::ProcessExited { code: None } => formatter.write_str("process exited"),
            Self::Io { kind } => write!(formatter, "io error: {kind}"),
            Self::Disposed => formatter.write_str("RPC session disposed"),
            Self::CapabilityMismatch { detail } => {
                write!(formatter, "capability mismatch: {detail}")
            }
            Self::Protocol { failure } => write!(formatter, "protocol failure: {failure}"),
            Self::HandshakeTimeout { stage, timeout } => {
                write!(
                    formatter,
                    "handshake stage {stage} timed out after {timeout:?}"
                )
            }
        }
    }
}

impl std::error::Error for RpcFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Framing(failure) => Some(failure),
            Self::CapabilityMismatch { detail } => Some(detail),
            Self::Protocol { failure } => Some(failure),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn handshake_failure_variants_display_without_payload_secrets_and_expose_sources() {
        let capability = RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::SchemaHashMismatch {
                tool: "search".to_string(),
                expected: "expected-hash".to_string(),
                actual: Some("actual-hash".to_string()),
            },
        };
        assert!(capability.to_string().contains("search"));
        assert!(capability.to_string().contains("expected-hash"));
        assert!(capability.source().is_some());

        let protocol = RpcFailure::Protocol {
            failure: ProtocolFailure::NegotiationRefused,
        };
        assert_eq!(
            protocol.to_string(),
            "protocol failure: protocol negotiation refused"
        );
        assert!(protocol.source().is_some());

        let timeout = RpcFailure::HandshakeTimeout {
            stage: HandshakeStage::NegotiateProtocol,
            timeout: Duration::from_secs(10),
        };
        assert!(timeout.to_string().contains("negotiate_protocol"));
        assert!(timeout.to_string().contains("10s"));

        assert_eq!(
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool {
                    name: "submit_report".to_string(),
                },
            }
            .to_string(),
            "capability mismatch: missing tool `submit_report`"
        );
        assert_eq!(
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::UnexpectedBuiltin {
                    name: "bash".to_string(),
                },
            }
            .to_string(),
            "capability mismatch: unexpected built-in tool `bash`"
        );
        assert_eq!(
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::DuplicateTool {
                    name: "create_card".to_string(),
                },
            }
            .to_string(),
            "capability mismatch: duplicate tool `create_card`"
        );
        assert_eq!(
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::SchemaHashMismatch {
                    tool: "create_card".to_string(),
                    expected: "expected-hash".to_string(),
                    actual: None,
                },
            }
            .to_string(),
            "capability mismatch: schema hash mismatch for tool `create_card`: expected expected-hash, got none"
        );
        assert_eq!(
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::InvalidToolDefinition {
                    reason: InvalidToolDefinitionReason::ParametersNotObject,
                },
            }
            .to_string(),
            "capability mismatch: invalid host tool definition: parameters is not a JSON object"
        );
        assert_eq!(
            RpcFailure::Protocol {
                failure: ProtocolFailure::ReadySupportedVersions { required: 2 },
            }
            .to_string(),
            "protocol failure: ready frame does not advertise required protocol version 2"
        );
        assert_eq!(
            RpcFailure::Protocol {
                failure: ProtocolFailure::ReadyProtocolVersion {
                    expected: 1,
                    actual: Some(2),
                },
            }
            .to_string(),
            "protocol failure: ready protocol version 2 does not match required 1"
        );
    }
}
