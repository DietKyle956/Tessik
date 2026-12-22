//! Raw OMP RPC v2 frame type strings and `rpc_chunk` encode/decode primitives.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};

use crate::rpc::limits::MAX_CHUNK_BYTES;

pub const READY_FRAME_TYPE: &str = "ready";
pub const NEGOTIATE_PROTOCOL_FRAME_TYPE: &str = "negotiate_protocol";
pub const NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE: &str = "negotiate_protocol_result";
pub const GET_STATE_FRAME_TYPE: &str = "get_state";
pub const GET_STATE_RESULT_FRAME_TYPE: &str = "get_state_result";
pub const SET_HOST_TOOLS_FRAME_TYPE: &str = "set_host_tools";
pub const SET_HOST_TOOLS_RESULT_FRAME_TYPE: &str = "set_host_tools_result";
pub const ABORT_FRAME_TYPE: &str = "abort";
pub const ABORT_RESULT_FRAME_TYPE: &str = "abort_result";
pub const PROMPT_FRAME_TYPE: &str = "prompt";
pub const STEER_FRAME_TYPE: &str = "steer";
pub const STEER_RESULT_FRAME_TYPE: &str = "steer_result";
pub const FOLLOW_UP_FRAME_TYPE: &str = "follow_up";
pub const FOLLOW_UP_RESULT_FRAME_TYPE: &str = "follow_up_result";
pub const COMPACT_FRAME_TYPE: &str = "compact";
pub const COMPACT_RESULT_FRAME_TYPE: &str = "compact_result";
pub const SET_MODEL_FRAME_TYPE: &str = "set_model";
pub const SET_MODEL_RESULT_FRAME_TYPE: &str = "set_model_result";
pub const SET_THINKING_LEVEL_FRAME_TYPE: &str = "set_thinking_level";
pub const SET_THINKING_LEVEL_RESULT_FRAME_TYPE: &str = "set_thinking_level_result";
pub const RPC_CHUNK_FRAME_TYPE: &str = "rpc_chunk";
pub const RPC_FRAME_ERROR_FRAME_TYPE: &str = "rpc_frame_error";
pub const HOST_TOOL_CALL_FRAME_TYPE: &str = "host_tool_call";
pub const HOST_TOOL_RESULT_FRAME_TYPE: &str = "host_tool_result";
pub const HOST_TOOL_UPDATE_FRAME_TYPE: &str = "host_tool_update";
pub const HOST_TOOL_CANCEL_FRAME_TYPE: &str = "host_tool_cancel";
pub const PROMPT_RESULT_FRAME_TYPE: &str = "prompt_result";
pub const TURN_END_FRAME_TYPE: &str = "turn_end";
pub const AGENT_END_FRAME_TYPE: &str = "agent_end";
pub const SESSION_SETTLED_FRAME_TYPE: &str = "session_settled";
/// Boolean field on `prompt_result` reporting whether the Session settled.
pub const SESSION_SETTLED_FIELD: &str = "sessionSettled";

/// Protocol version advertised by the child's `ready` frame.
pub const READY_PROTOCOL_VERSION: u32 = 1;
/// Protocol version negotiated for the mandatory v2 RPC session.
pub const NEGOTIATED_PROTOCOL_VERSION: u32 = 2;

pub const CHUNK_ID_FIELD: &str = "chunkId";
pub const CHUNK_INDEX_FIELD: &str = "index";
pub const CHUNK_TOTAL_FIELD: &str = "total";
/// OMP v2 alias for `total`; Tessik emits `total` and accepts either.
pub const CHUNK_COUNT_FIELD: &str = "count";
pub const CHUNK_DATA_FIELD: &str = "data";

const FRAME_TYPE_FIELD: &str = "type";

/// Inbound event frames known to this adapter version. Unknown additive frame
/// types are logged without payloads and skipped by the connection layer.
pub const KNOWN_INBOUND_EVENT_FRAME_TYPES: &[&str] = &[
    READY_FRAME_TYPE,
    HOST_TOOL_CALL_FRAME_TYPE,
    HOST_TOOL_UPDATE_FRAME_TYPE,
    HOST_TOOL_CANCEL_FRAME_TYPE,
    PROMPT_RESULT_FRAME_TYPE,
    SESSION_SETTLED_FRAME_TYPE,
    "agent_start",
    AGENT_END_FRAME_TYPE,
    "turn_start",
    TURN_END_FRAME_TYPE,
    "message_start",
    "message_update",
    "message_end",
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
    "auto_compaction_start",
    "auto_compaction_end",
    "auto_retry_start",
    "auto_retry_end",
    "model_changed",
    "queue_update",
    "notice",
];

/// Returns whether `frame_type` is an inbound event frame known to this
/// adapter version.
pub fn is_known_inbound_event_frame(frame_type: &str) -> bool {
    KNOWN_INBOUND_EVENT_FRAME_TYPES.contains(&frame_type)
}

/// Control command acknowledgement frame types with fixed command timeouts.
pub const CONTROL_RESULT_FRAME_TYPES: &[&str] = &[
    NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
    GET_STATE_RESULT_FRAME_TYPE,
    SET_HOST_TOOLS_RESULT_FRAME_TYPE,
    ABORT_RESULT_FRAME_TYPE,
    STEER_RESULT_FRAME_TYPE,
    FOLLOW_UP_RESULT_FRAME_TYPE,
    COMPACT_RESULT_FRAME_TYPE,
    SET_MODEL_RESULT_FRAME_TYPE,
    SET_THINKING_LEVEL_RESULT_FRAME_TYPE,
];

/// Returns whether `frame_type` acknowledges a control command.
pub fn is_control_result_frame_type(frame_type: &str) -> bool {
    CONTROL_RESULT_FRAME_TYPES.contains(&frame_type)
}

/// One decoded `rpc_chunk` frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkFrame {
    pub chunk_id: String,
    pub index: u32,
    pub total: u32,
    pub data: String,
}

/// Typed failure while decoding one `rpc_chunk` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkDecodeError {
    MissingField,
    InvalidField,
    UnsupportedFrameType,
    ConflictingCountFields,
}

impl fmt::Display for ChunkDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField => formatter.write_str("rpc_chunk frame is missing a field"),
            Self::InvalidField => formatter.write_str("rpc_chunk frame has an invalid field"),
            Self::UnsupportedFrameType => formatter.write_str("frame type is not rpc_chunk"),
            Self::ConflictingCountFields => {
                formatter.write_str("rpc_chunk total and count disagree")
            }
        }
    }
}

impl std::error::Error for ChunkDecodeError {}

fn parse_u32_field(value: &Value) -> Result<u32, ChunkDecodeError> {
    let integer = value.as_u64().ok_or(ChunkDecodeError::InvalidField)?;
    u32::try_from(integer).map_err(|_| ChunkDecodeError::InvalidField)
}

/// Decodes one `rpc_chunk` JSON value, ignoring extra fields.
pub fn decode_chunk_frame(value: &Value) -> Result<ChunkFrame, ChunkDecodeError> {
    let object = value.as_object().ok_or(ChunkDecodeError::InvalidField)?;
    let frame_type = object
        .get(FRAME_TYPE_FIELD)
        .ok_or(ChunkDecodeError::MissingField)?
        .as_str()
        .ok_or(ChunkDecodeError::InvalidField)?;
    if frame_type != RPC_CHUNK_FRAME_TYPE {
        return Err(ChunkDecodeError::UnsupportedFrameType);
    }

    let chunk_id = object
        .get(CHUNK_ID_FIELD)
        .ok_or(ChunkDecodeError::MissingField)?
        .as_str()
        .ok_or(ChunkDecodeError::InvalidField)?;
    if chunk_id.is_empty() {
        return Err(ChunkDecodeError::InvalidField);
    }

    let index = parse_u32_field(
        object
            .get(CHUNK_INDEX_FIELD)
            .ok_or(ChunkDecodeError::MissingField)?,
    )?;
    // OMP v2 chunk frames carry `count`; Tessik's stand-in and tests carry
    // `total`. Accept either, but fail closed when both disagree.
    let total_field = object
        .get(CHUNK_TOTAL_FIELD)
        .map(parse_u32_field)
        .transpose()?;
    let count_field = object
        .get(CHUNK_COUNT_FIELD)
        .map(parse_u32_field)
        .transpose()?;
    let total = match (total_field, count_field) {
        (Some(total), Some(count)) if total != count => {
            return Err(ChunkDecodeError::ConflictingCountFields);
        }
        (Some(total), _) => total,
        (None, Some(count)) => count,
        (None, None) => return Err(ChunkDecodeError::MissingField),
    };
    if total == 0 || index >= total {
        return Err(ChunkDecodeError::InvalidField);
    }

    // Extra fields (including OMP's `byteLength`, the whole payload size) are
    // ignored; reassembly limits are enforced on the decoded bytes.
    let data = object
        .get(CHUNK_DATA_FIELD)
        .ok_or(ChunkDecodeError::MissingField)?
        .as_str()
        .ok_or(ChunkDecodeError::InvalidField)?;

    Ok(ChunkFrame {
        chunk_id: chunk_id.to_string(),
        index,
        total,
        data: data.to_string(),
    })
}

/// Encodes one `rpc_chunk` JSON value.
pub fn encode_chunk_frame(chunk: &ChunkFrame) -> Value {
    let mut object = Map::new();
    object.insert(
        FRAME_TYPE_FIELD.to_string(),
        Value::String(RPC_CHUNK_FRAME_TYPE.to_string()),
    );
    object.insert(
        CHUNK_ID_FIELD.to_string(),
        Value::String(chunk.chunk_id.clone()),
    );
    object.insert(CHUNK_INDEX_FIELD.to_string(), Value::from(chunk.index));
    object.insert(CHUNK_TOTAL_FIELD.to_string(), Value::from(chunk.total));
    object.insert(
        CHUNK_DATA_FIELD.to_string(),
        Value::String(chunk.data.clone()),
    );
    Value::Object(object)
}

/// Typed failure while splitting a payload into `rpc_chunk` frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkEncodeError {
    EmptyChunkSize,
    ChunkSizeTooLarge,
}

impl fmt::Display for ChunkEncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyChunkSize => formatter.write_str("chunk size must be greater than zero"),
            Self::ChunkSizeTooLarge => formatter.write_str("chunk size exceeds the maximum"),
        }
    }
}

impl std::error::Error for ChunkEncodeError {}

/// Splits `payload` into base64-encoded `rpc_chunk` frames of at most
/// `chunk_size` raw bytes each. An empty payload produces one empty chunk.
pub fn chunk_frames(
    chunk_id: &str,
    payload: &[u8],
    chunk_size: usize,
) -> Result<Vec<Value>, ChunkEncodeError> {
    if chunk_size == 0 {
        return Err(ChunkEncodeError::EmptyChunkSize);
    }
    if chunk_size > MAX_CHUNK_BYTES {
        return Err(ChunkEncodeError::ChunkSizeTooLarge);
    }

    if payload.is_empty() {
        return Ok(vec![encode_chunk_frame(&ChunkFrame {
            chunk_id: chunk_id.to_string(),
            index: 0,
            total: 1,
            data: STANDARD.encode([]),
        })]);
    }

    let chunk_count = payload.len().div_ceil(chunk_size);
    let total = u32::try_from(chunk_count).map_err(|_| ChunkEncodeError::ChunkSizeTooLarge)?;
    let mut frames = Vec::with_capacity(chunk_count);
    for (position, bytes) in payload.chunks(chunk_size).enumerate() {
        let index = u32::try_from(position).map_err(|_| ChunkEncodeError::ChunkSizeTooLarge)?;
        frames.push(encode_chunk_frame(&ChunkFrame {
            chunk_id: chunk_id.to_string(),
            index,
            total,
            data: STANDARD.encode(bytes),
        }));
    }
    Ok(frames)
}
