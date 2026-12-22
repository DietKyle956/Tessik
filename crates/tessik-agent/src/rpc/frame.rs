//! JSONL frame decoding and host command line encoding.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use crate::rpc::error::{ChunkErrorReason, FramingFailure};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    ChunkDecodeError, RPC_CHUNK_FRAME_TYPE, RPC_FRAME_ERROR_FRAME_TYPE, decode_chunk_frame,
};

struct Reassembly {
    total: u32,
    next_index: u32,
    bytes: Vec<u8>,
}

/// Incremental decoder for newline-delimited JSON frames with a hard frame cap.
pub struct FrameDecoder {
    limits: RpcLimits,
    buffer: Vec<u8>,
    reassembly: HashMap<String, Reassembly>,
    reassembled_bytes: usize,
    failure: Option<FramingFailure>,
}

impl FrameDecoder {
    pub fn new(limits: RpcLimits) -> Self {
        Self {
            limits,
            buffer: Vec::new(),
            reassembly: HashMap::new(),
            reassembled_bytes: 0,
            failure: None,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if self.failure.is_some() {
            return;
        }
        self.buffer.extend_from_slice(bytes);
    }

    pub fn next_frame(&mut self) -> Option<Result<Value, FramingFailure>> {
        if self.failure.is_some() {
            return None;
        }

        loop {
            let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') else {
                let buffered = self.buffer.len();
                let content_bytes = if self.buffer.last() == Some(&b'\r') {
                    buffered.saturating_sub(1)
                } else {
                    buffered
                };
                if content_bytes > self.limits.max_frame_bytes {
                    let failure = FramingFailure::OversizeFrame {
                        limit_bytes: self.limits.max_frame_bytes,
                        observed_bytes: content_bytes,
                    };
                    return Some(Err(self.fail(failure)));
                }
                return None;
            };

            let mut line_end = newline;
            if line_end > 0 && self.buffer[line_end - 1] == b'\r' {
                line_end -= 1;
            }
            let observed_bytes = line_end;
            if observed_bytes > self.limits.max_frame_bytes {
                let failure = FramingFailure::OversizeFrame {
                    limit_bytes: self.limits.max_frame_bytes,
                    observed_bytes,
                };
                return Some(Err(self.fail(failure)));
            }

            if line_end == 0 {
                return Some(Err(self.fail(FramingFailure::MalformedJson)));
            }
            let value: Value = match serde_json::from_slice(&self.buffer[..line_end]) {
                Ok(value) => value,
                Err(_) => return Some(Err(self.fail(FramingFailure::MalformedJson))),
            };
            self.buffer.drain(..=newline);
            let frame_type = match frame_type(&value) {
                Ok(frame_type) => frame_type,
                Err(failure) => return Some(Err(self.fail(failure))),
            };
            if frame_type == RPC_FRAME_ERROR_FRAME_TYPE {
                return Some(Err(self.fail(FramingFailure::FrameError)));
            }
            if frame_type == RPC_CHUNK_FRAME_TYPE {
                match self.consume_chunk(&value) {
                    Ok(Some(frame)) => return Some(Ok(frame)),
                    Ok(None) => continue,
                    Err(failure) => return Some(Err(self.fail(failure))),
                }
            }
            return Some(Ok(value));
        }
    }

    pub fn finish(&mut self) -> Option<Result<Value, FramingFailure>> {
        if self.failure.is_some() {
            return None;
        }
        if let Some(result) = self.next_frame() {
            return Some(result);
        }
        if !self.buffer.is_empty() {
            return Some(Err(self.fail(FramingFailure::IncompleteFrame)));
        }
        if !self.reassembly.is_empty() {
            return Some(Err(self.fail(FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::Incomplete,
            })));
        }
        None
    }

    fn consume_chunk(&mut self, value: &Value) -> Result<Option<Value>, FramingFailure> {
        let chunk = match decode_chunk_frame(value) {
            Ok(chunk) => chunk,
            Err(ChunkDecodeError::MissingField) => {
                return Err(FramingFailure::InvalidChunk {
                    reason: ChunkErrorReason::MissingField,
                });
            }
            Err(ChunkDecodeError::InvalidField | ChunkDecodeError::UnsupportedFrameType) => {
                return Err(FramingFailure::InvalidChunk {
                    reason: ChunkErrorReason::InvalidField,
                });
            }
            Err(ChunkDecodeError::ConflictingCountFields) => {
                return Err(FramingFailure::InvalidChunk {
                    reason: ChunkErrorReason::ConflictingCountFields,
                });
            }
        };
        let decoded = STANDARD
            .decode(&chunk.data)
            .map_err(|_| FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::InvalidBase64,
            })?;
        if decoded.len() > self.limits.max_chunk_bytes {
            return Err(FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::ChunkTooLarge,
            });
        }

        let in_flight_reassemblies = self.reassembly.len();
        match self.reassembly.entry(chunk.chunk_id.clone()) {
            Entry::Occupied(mut entry) => {
                let state = entry.get_mut();
                if state.total != chunk.total {
                    return Err(FramingFailure::InvalidChunk {
                        reason: ChunkErrorReason::TotalMismatch,
                    });
                }
                if chunk.index != state.next_index {
                    return Err(FramingFailure::InvalidChunk {
                        reason: ChunkErrorReason::UnexpectedIndex,
                    });
                }
                let observed = self.reassembled_bytes.saturating_add(decoded.len());
                if observed > self.limits.max_reassembled_bytes {
                    return Err(FramingFailure::ReassembledCapExceeded {
                        limit_bytes: self.limits.max_reassembled_bytes,
                        observed_bytes: observed,
                    });
                }
                state.bytes.extend_from_slice(&decoded);
                self.reassembled_bytes = observed;
                state.next_index += 1;
                if state.next_index == state.total {
                    let state = entry.remove();
                    self.reassembled_bytes =
                        self.reassembled_bytes.saturating_sub(state.bytes.len());
                    parse_reassembled(&state.bytes).map(Some)
                } else {
                    Ok(None)
                }
            }
            Entry::Vacant(entry) => {
                if chunk.index != 0 {
                    return Err(FramingFailure::InvalidChunk {
                        reason: ChunkErrorReason::UnexpectedIndex,
                    });
                }
                if chunk.total > 1
                    && in_flight_reassemblies >= self.limits.max_in_flight_reassemblies
                {
                    return Err(FramingFailure::InvalidChunk {
                        reason: ChunkErrorReason::TooManyReassemblies,
                    });
                }
                let observed = self.reassembled_bytes.saturating_add(decoded.len());
                if observed > self.limits.max_reassembled_bytes {
                    return Err(FramingFailure::ReassembledCapExceeded {
                        limit_bytes: self.limits.max_reassembled_bytes,
                        observed_bytes: observed,
                    });
                }
                if chunk.total == 1 {
                    return parse_reassembled(&decoded).map(Some);
                }
                entry.insert(Reassembly {
                    total: chunk.total,
                    next_index: 1,
                    bytes: decoded,
                });
                self.reassembled_bytes = observed;
                Ok(None)
            }
        }
    }

    fn fail(&mut self, failure: FramingFailure) -> FramingFailure {
        self.buffer.clear();
        self.reassembly.clear();
        self.reassembled_bytes = 0;
        self.failure = Some(failure.clone());
        failure
    }
}

fn parse_reassembled(bytes: &[u8]) -> Result<Value, FramingFailure> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| FramingFailure::MalformedJson)?;
    let frame_type = frame_type(&value)?;
    if frame_type == RPC_CHUNK_FRAME_TYPE {
        return Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::NestedChunk,
        });
    }
    if frame_type == RPC_FRAME_ERROR_FRAME_TYPE {
        return Err(FramingFailure::FrameError);
    }
    Ok(value)
}

fn frame_type(value: &Value) -> Result<&str, FramingFailure> {
    let object = value.as_object().ok_or(FramingFailure::MalformedFrame)?;
    object
        .get("type")
        .and_then(Value::as_str)
        .ok_or(FramingFailure::MalformedFrame)
}

/// Encodes one compact host command as a single JSONL line.
pub fn encode_command_line(limits: &RpcLimits, command: &Value) -> Result<Vec<u8>, FramingFailure> {
    if !command.is_object() {
        return Err(FramingFailure::MalformedFrame);
    }
    let mut encoded = serde_json::to_vec(command).map_err(|_| FramingFailure::MalformedJson)?;
    if encoded.len() > limits.max_host_command_bytes {
        return Err(FramingFailure::OversizeCommand {
            limit_bytes: limits.max_host_command_bytes,
            observed_bytes: encoded.len(),
        });
    }
    encoded.push(b'\n');
    Ok(encoded)
}
