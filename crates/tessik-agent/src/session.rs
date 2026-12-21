//! Lazy OMP Session handle and mandatory RPC v2 open handshake (ADR 0004).
//!
//! Opening a [`Session`] prepares its isolated files and stores the complete
//! core-supplied host tool definitions without spawning a child. The first
//! prompt or dispatch calls [`Session::ensure_started`], which spawns one
//! child lazily and runs the mandatory ready, v2 negotiation, built-in tool
//! surface, host tool installation, exact `toolNames`, and canonical schema
//! hash verification. Any failure disposes the child before returning.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use tessik_core::keychain::Keychain;

use crate::launch::{
    HostEnvironment, LaunchError, LaunchPlan, PreparedSession, SessionProfile, SessionRequest,
    prepare_session,
};
use crate::omp::VerifiedOmpBinary;
use crate::rpc::connection::RpcConnection;
use crate::rpc::error::{CapabilityMismatchDetail, HandshakeStage, ProtocolFailure, RpcFailure};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    GET_STATE_FRAME_TYPE, NEGOTIATED_PROTOCOL_VERSION, READY_FRAME_TYPE, READY_PROTOCOL_VERSION,
    SET_HOST_TOOLS_FRAME_TYPE,
};
use crate::rpc::schema::canonical_schema_hash;

/// Public trigger that gates lazy child spawn for an open Session.
///
/// The first prompt or dispatch calls [`Session::ensure_started`] with its
/// trigger; later triggers reuse the verified live connection without
/// respawning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTrigger {
    /// First prompt submission for this Session.
    Prompt,
    /// First dispatch of this Session.
    Dispatch,
}

/// Observable lifecycle state of an open [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Files are prepared and no child has been spawned.
    Prepared,
    /// The child is live and has passed the complete open handshake.
    Started,
}

/// An open OMP Session whose child spawns lazily on the first trigger.
///
/// Construction via [`Session::open`] prepares isolated `0700`/`0600` files
/// and validates the supplied host tool definitions without spawning. The
/// adapter never owns a Mind or Drone host tool catalog; callers supply the
/// complete definition set from core, and [`Session::set_host_tools`] replaces
/// the whole map on every call.
pub struct Session<'a> {
    prepared: PreparedSession,
    host: HostEnvironment,
    binary: VerifiedOmpBinary,
    keychain: &'a dyn Keychain,
    resume: Option<PathBuf>,
    limits: RpcLimits,
    host_tools: Vec<Value>,
    connection: Option<RpcConnection>,
}

impl<'a> Session<'a> {
    /// Prepare a Session's files and construct an open, unspawned Session.
    ///
    /// This validates and stores the complete core-supplied host tool
    /// definitions, calls [`prepare_session`], and performs no child spawn.
    pub fn open(
        request: SessionRequest<'_>,
        host: HostEnvironment,
        binary: VerifiedOmpBinary,
        keychain: &'a dyn Keychain,
        host_tools: Vec<Value>,
        limits: RpcLimits,
    ) -> Result<Self, LaunchError> {
        validate_host_tools(&host_tools).map_err(LaunchError::Rpc)?;
        let prepared = prepare_session(request)?;
        Ok(Self::from_validated(
            prepared, host, binary, keychain, host_tools, limits,
        ))
    }

    /// Construct an open, unspawned Session from an already prepared Session.
    pub fn from_prepared(
        prepared: PreparedSession,
        host: HostEnvironment,
        binary: VerifiedOmpBinary,
        keychain: &'a dyn Keychain,
        host_tools: Vec<Value>,
        limits: RpcLimits,
    ) -> Result<Self, LaunchError> {
        validate_host_tools(&host_tools).map_err(LaunchError::Rpc)?;
        Ok(Self::from_validated(
            prepared, host, binary, keychain, host_tools, limits,
        ))
    }

    fn from_validated(
        prepared: PreparedSession,
        host: HostEnvironment,
        binary: VerifiedOmpBinary,
        keychain: &'a dyn Keychain,
        host_tools: Vec<Value>,
        limits: RpcLimits,
    ) -> Self {
        Self {
            prepared,
            host,
            binary,
            keychain,
            resume: None,
            limits,
            host_tools,
            connection: None,
        }
    }

    /// Set the optional native session file passed with `--resume`.
    pub fn with_resume(mut self, resume: Option<PathBuf>) -> Self {
        self.resume = resume;
        self
    }

    /// Prepared isolated Session files and metadata.
    pub fn prepared(&self) -> &PreparedSession {
        &self.prepared
    }

    /// Complete host tool definitions currently supplied by core.
    pub fn host_tools(&self) -> &[Value] {
        &self.host_tools
    }

    /// Current observable lifecycle state without spawning or mutating.
    pub fn state(&self) -> SessionState {
        if self.connection.is_some() {
            SessionState::Started
        } else {
            SessionState::Prepared
        }
    }

    /// Whether a live child connection is currently held.
    ///
    /// Consulting this never spawns a child.
    pub fn is_spawned(&self) -> bool {
        self.connection.is_some()
    }

    /// The live verified connection, when the Session has started.
    pub fn connection(&self) -> Option<&RpcConnection> {
        self.connection.as_ref()
    }

    /// Single gate used by the first prompt or dispatch.
    ///
    /// The first trigger spawns one child and runs the complete mandatory open
    /// handshake against the stored complete host tool definitions. Later
    /// triggers reuse the verified live connection and never respawn. Any
    /// spawn or handshake failure disposes the child before returning.
    pub fn ensure_started(&mut self, _trigger: SessionTrigger) -> Result<(), LaunchError> {
        if self.connection.is_some() {
            return Ok(());
        }
        let plan = LaunchPlan::with_resume(&self.prepared, &self.host, self.resume.as_deref());
        let connection = plan.spawn(&self.binary, self.keychain, self.limits.clone())?;
        if let Err(failure) = perform_open_handshake(
            &connection,
            *self.prepared.profile(),
            &self.host_tools,
            &self.limits,
        ) {
            connection.dispose();
            return Err(LaunchError::Rpc(failure));
        }
        self.connection = Some(connection);
        Ok(())
    }

    /// Replace the complete host tool definition set.
    ///
    /// Before the child starts this only stores the validated complete set and
    /// never spawns. When already started it sends the complete new set (the
    /// adapter never merges or caches a partial map), re-verifies the exact
    /// returned `toolNames` and every canonical schema hash in `dumpTools`,
    /// and disposes the child fail-closed on any mismatch.
    pub fn set_host_tools(&mut self, host_tools: Vec<Value>) -> Result<(), LaunchError> {
        validate_host_tools(&host_tools).map_err(LaunchError::Rpc)?;
        self.host_tools = host_tools;
        let result = match self.connection.as_ref() {
            Some(connection) => install_and_verify_host_tools(
                connection,
                *self.prepared.profile(),
                &self.host_tools,
            ),
            None => return Ok(()),
        };
        if let Err(failure) = result {
            self.dispose();
            return Err(LaunchError::Rpc(failure));
        }
        Ok(())
    }

    /// Immediately dispose the child process tree, if any.
    pub fn dispose(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.dispose();
        }
    }
}

fn validate_host_tools(host_tools: &[Value]) -> Result<Vec<String>, RpcFailure> {
    let mut names = Vec::with_capacity(host_tools.len());
    let mut seen = HashSet::new();
    for definition in host_tools {
        let Some(object) = definition.as_object() else {
            return Err(invalid_definition(
                "host tool definition must be a JSON object",
            ));
        };
        let Some(name) = object.get("name").and_then(Value::as_str) else {
            return Err(invalid_definition(
                "host tool definition must carry a string name",
            ));
        };
        if name.is_empty() {
            return Err(invalid_definition("host tool name must not be empty"));
        }
        if !seen.insert(name.to_string()) {
            return Err(invalid_definition("host tool names must be unique"));
        }
        names.push(name.to_string());
    }
    Ok(names)
}

fn invalid_definition(reason: &'static str) -> RpcFailure {
    RpcFailure::CapabilityMismatch {
        detail: CapabilityMismatchDetail::InvalidDefinition { reason },
    }
}

fn invalid_surface(reason: &'static str) -> RpcFailure {
    RpcFailure::CapabilityMismatch {
        detail: CapabilityMismatchDetail::InvalidSurface { reason },
    }
}

fn map_control_failure(failure: RpcFailure, stage: HandshakeStage) -> RpcFailure {
    match failure {
        RpcFailure::CommandTimeout { timeout, .. } => {
            RpcFailure::HandshakeTimeout { stage, timeout }
        }
        other => other,
    }
}

fn perform_open_handshake(
    connection: &RpcConnection,
    profile: SessionProfile,
    host_tools: &[Value],
    limits: &RpcLimits,
) -> Result<(), RpcFailure> {
    let ready = wait_for_ready(connection, limits.ready_timeout)?;
    verify_ready(&ready)?;
    verify_negotiation(connection)?;
    let state = get_state_success(connection)?;
    let surface = parse_dump_tools(&state)?;
    verify_builtin_surface(&surface, profile, &[])?;
    install_and_verify_host_tools(connection, profile, host_tools)?;
    Ok(())
}

fn wait_for_ready(connection: &RpcConnection, timeout: Duration) -> Result<Value, RpcFailure> {
    let deadline = Instant::now().checked_add(timeout);
    loop {
        let remaining = match deadline {
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(RpcFailure::HandshakeTimeout {
                        stage: HandshakeStage::Ready,
                        timeout,
                    });
                }
                deadline.saturating_duration_since(now)
            }
            None => timeout,
        };
        match connection.recv_frame_timeout(remaining) {
            Ok(Some(frame)) => {
                if frame.get("type").and_then(Value::as_str) == Some(READY_FRAME_TYPE) {
                    return Ok(frame);
                }
                // Ignore unrelated frames that arrive before ready; the ready
                // frame must still arrive within the bounded wait.
            }
            Ok(None) => {
                return Err(RpcFailure::HandshakeTimeout {
                    stage: HandshakeStage::Ready,
                    timeout,
                });
            }
            Err(failure) => return Err(failure),
        }
    }
}

fn verify_ready(ready: &Value) -> Result<(), RpcFailure> {
    let protocol_version = ready
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    if protocol_version != Some(READY_PROTOCOL_VERSION) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ReadyProtocolVersion {
                expected: READY_PROTOCOL_VERSION,
                actual: protocol_version,
            },
        });
    }
    let supports_v2 = ready
        .get("supportedProtocolVersions")
        .and_then(Value::as_array)
        .is_some_and(|versions| {
            versions
                .iter()
                .any(|version| version.as_u64() == Some(u64::from(NEGOTIATED_PROTOCOL_VERSION)))
        });
    if !supports_v2 {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ReadySupportedVersions {
                required: NEGOTIATED_PROTOCOL_VERSION,
            },
        });
    }
    Ok(())
}

fn verify_negotiation(connection: &RpcConnection) -> Result<(), RpcFailure> {
    let result = connection
        .negotiate_protocol()
        .map_err(|failure| map_control_failure(failure, HandshakeStage::NegotiateProtocol))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::NegotiationRefused,
        });
    }
    Ok(())
}

fn get_state_success(connection: &RpcConnection) -> Result<Value, RpcFailure> {
    let result = connection
        .get_state()
        .map_err(|failure| map_control_failure(failure, HandshakeStage::GetState))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ControlRefused {
                command: GET_STATE_FRAME_TYPE,
            },
        });
    }
    Ok(result)
}

fn install_and_verify_host_tools(
    connection: &RpcConnection,
    profile: SessionProfile,
    host_tools: &[Value],
) -> Result<(), RpcFailure> {
    let expected_names = validate_host_tools(host_tools)?;
    let result = connection
        .set_host_tools(host_tools.to_vec())
        .map_err(|failure| map_control_failure(failure, HandshakeStage::SetHostTools))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ControlRefused {
                command: SET_HOST_TOOLS_FRAME_TYPE,
            },
        });
    }
    let actual_names = parse_tool_names(&result, &expected_names)?;
    if actual_names != expected_names {
        return Err(RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::ToolNamesMismatch {
                expected: expected_names,
                actual: actual_names,
            },
        });
    }
    let state = get_state_success(connection)?;
    let surface = parse_dump_tools(&state)?;
    verify_builtin_surface(&surface, profile, &expected_names)?;
    verify_host_tool_schemas(&surface, host_tools, &expected_names)?;
    Ok(())
}

fn parse_tool_names(result: &Value, expected: &[String]) -> Result<Vec<String>, RpcFailure> {
    let Some(value) = result.get("toolNames") else {
        return Err(RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::ToolNamesMismatch {
                expected: expected.to_vec(),
                actual: Vec::new(),
            },
        });
    };
    let array = value
        .as_array()
        .ok_or_else(|| invalid_surface("set_host_tools result toolNames is not an array"))?;
    let mut names = Vec::with_capacity(array.len());
    for item in array {
        let name = item
            .as_str()
            .ok_or_else(|| invalid_surface("toolNames contains a non-string entry"))?;
        names.push(name.to_string());
    }
    Ok(names)
}

struct DumpTool {
    name: String,
    schema_hash: Option<String>,
}

fn parse_dump_tools(state_result: &Value) -> Result<Vec<DumpTool>, RpcFailure> {
    let tools = state_result
        .get("dumpTools")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_surface("get_state result dumpTools is not an array"))?;
    let mut parsed = Vec::with_capacity(tools.len());
    for entry in tools {
        let object = entry
            .as_object()
            .ok_or_else(|| invalid_surface("dumpTools entry is not an object"))?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid_surface("dumpTools entry is missing a string name"))?;
        let schema_hash = match object.get("schemaHash") {
            None => None,
            Some(Value::String(hash)) => Some(hash.clone()),
            Some(_) => {
                return Err(invalid_surface(
                    "dumpTools entry schemaHash is not a string",
                ));
            }
        };
        parsed.push(DumpTool {
            name: name.to_string(),
            schema_hash,
        });
    }
    Ok(parsed)
}

fn verify_builtin_surface(
    surface: &[DumpTool],
    profile: SessionProfile,
    allowed_extra: &[String],
) -> Result<(), RpcFailure> {
    let expected = profile.builtin_tools();
    let actual_names: Vec<&str> = surface.iter().map(|tool| tool.name.as_str()).collect();
    let actual_set: HashSet<&str> = actual_names.iter().copied().collect();
    for builtin in expected {
        if !actual_set.contains(*builtin) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool {
                    name: (*builtin).to_string(),
                },
            });
        }
    }
    let allowed: HashSet<&str> = allowed_extra.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    for actual in &actual_names {
        if !seen.insert(*actual) || (!expected.contains(actual) && !allowed.contains(actual)) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::UnexpectedBuiltin {
                    name: (*actual).to_string(),
                },
            });
        }
    }
    Ok(())
}

fn verify_host_tool_schemas(
    surface: &[DumpTool],
    host_tools: &[Value],
    names: &[String],
) -> Result<(), RpcFailure> {
    for (definition, name) in host_tools.iter().zip(names.iter()) {
        let entry = surface
            .iter()
            .find(|tool| &tool.name == name)
            .ok_or_else(|| RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool { name: name.clone() },
            })?;
        let expected = canonical_schema_hash(definition);
        if entry.schema_hash.as_deref() != Some(expected.as_str()) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::SchemaHashMismatch {
                    tool: name.clone(),
                    expected,
                    actual: entry.schema_hash.clone(),
                },
            });
        }
    }
    Ok(())
}
