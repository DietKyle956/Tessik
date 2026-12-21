//! Typed RPC failures with stable, payload-free messages.

use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;

use crate::rpc::protocol::{
    ABORT_FRAME_TYPE, GET_STATE_FRAME_TYPE, NEGOTIATE_PROTOCOL_FRAME_TYPE,
    SET_HOST_TOOLS_FRAME_TYPE,
};

/// Reason an `rpc_chunk` frame or chunk sequence was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkErrorReason {
    MissingField,
    InvalidField,
    InvalidBase64,
    UnexpectedIndex,
    TotalMismatch,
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
    Other(String),
}

impl CommandKind {
    pub fn from_command_type(command_type: &str) -> Self {
        match command_type {
            NEGOTIATE_PROTOCOL_FRAME_TYPE => Self::NegotiateProtocol,
            GET_STATE_FRAME_TYPE => Self::GetState,
            SET_HOST_TOOLS_FRAME_TYPE => Self::SetHostTools,
            ABORT_FRAME_TYPE => Self::Abort,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn command_type(&self) -> &str {
        match self {
            Self::NegotiateProtocol => NEGOTIATE_PROTOCOL_FRAME_TYPE,
            Self::GetState => GET_STATE_FRAME_TYPE,
            Self::SetHostTools => SET_HOST_TOOLS_FRAME_TYPE,
            Self::Abort => ABORT_FRAME_TYPE,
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
            Self::Other(_) => formatter.write_str("unknown command"),
        }
    }
}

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
        }
    }
}

impl std::error::Error for RpcFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Framing(failure) => Some(failure),
            _ => None,
        }
    }
}
