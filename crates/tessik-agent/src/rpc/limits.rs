//! ADR-0004 RPC limits defined once and injectable for deterministic tests.

use std::time::Duration;

use tessik_core::{HOST_TOOL_CALL_TIMEOUT, MAX_PENDING_HOST_TOOL_CALLS};

/// Maximum individual stdout frame payload size (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1_048_576;
/// Maximum reassembled `rpc_chunk` payload size (64 MiB).
pub const MAX_REASSEMBLED_BYTES: usize = 67_108_864;
/// Maximum concurrent in-flight `rpc_chunk` reassembly sequences.
pub const MAX_IN_FLIGHT_REASSEMBLIES: usize = 64;
/// Maximum single-line host-to-OMP command size (1 MiB).
pub const MAX_HOST_COMMAND_BYTES: usize = 1_048_576;
/// Maximum base64 payload carried by one chunk frame (256 KiB).
pub const MAX_CHUNK_BYTES: usize = 262_144;
/// Maximum child stderr line length processed and logged (16 KiB).
pub const STDERR_LINE_MAX_BYTES: usize = 16 * 1024;
/// Maximum queued outbound host commands.
pub const OUTBOUND_QUEUE_CAPACITY: usize = 64;
/// Inbound queue high-water mark in bytes.
pub const INBOUND_HIGH_WATER_BYTES: usize = 8 * 1024 * 1024;
/// Inbound queue high-water mark in frames.
pub const INBOUND_HIGH_WATER_FRAMES: usize = 1024;
/// Inbound queue low-water mark in bytes (50% hysteresis; ADR leaves the
/// numeric value open).
pub const INBOUND_LOW_WATER_BYTES: usize = 4 * 1024 * 1024;
/// Inbound queue low-water mark in frames.
pub const INBOUND_LOW_WATER_FRAMES: usize = 512;
/// Inbound queue hard cap in bytes: high-water plus one maximum frame.
pub const INBOUND_MAX_BYTES: usize = INBOUND_HIGH_WATER_BYTES + MAX_FRAME_BYTES;
/// Inbound queue hard cap in frames: high-water plus one frame.
pub const INBOUND_MAX_FRAMES: usize = INBOUND_HIGH_WATER_FRAMES + 1;
/// Timeout for control command acknowledgements.
pub const CONTROL_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for the child's initial `ready` frame on Session open (ADR-0004).
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for `abort` acknowledgement.
pub const ABORT_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Graceful dispose wait for the direct child to exit before killing the
/// process tree (ADR-0004).
pub const DISPOSE_GRACEFUL_WAIT: Duration = Duration::from_secs(5);
/// Graceful dispose wait for the process tree to exit after a forced kill
/// (ADR-0004).
pub const DISPOSE_KILL_WAIT: Duration = Duration::from_secs(2);
/// One bounded window for Hub shutdown child disposal (ADR-0004).
///
/// Every live child is disposed concurrently, so the total shutdown wait is
/// bounded by one disposal window rather than the sum over children. Derived
/// from the disposal limits so the constants have one source of truth: a
/// child's worst case is the bounded writer drain, the graceful wait, the
/// forced-kill wait, and the bounded post-kill thread join.
pub const HUB_SHUTDOWN_WINDOW: Duration = DISPOSE_GRACEFUL_WAIT
    .saturating_add(DISPOSE_KILL_WAIT)
    .saturating_add(min_duration(WRITER_DRAIN_TIMEOUT, DISPOSE_GRACEFUL_WAIT))
    .saturating_add(min_duration(WRITER_DRAIN_TIMEOUT, DISPOSE_KILL_WAIT));
/// Upper bound on waiting for the writer thread to drain queued commands and
/// close child stdin during graceful disposal, and for joining transport
/// threads after a clean exit; disposal detaches wedged threads rather than
/// blocking.
pub const WRITER_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

const fn min_duration(a: Duration, b: Duration) -> Duration {
    if a.as_nanos() <= b.as_nanos() { a } else { b }
}

/// Injectable RPC limits. Production uses [`RpcLimits::default`]; tests
/// override individual fields to keep framing and backpressure tests fast and
/// deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcLimits {
    pub max_frame_bytes: usize,
    pub max_reassembled_bytes: usize,
    pub max_in_flight_reassemblies: usize,
    pub max_host_command_bytes: usize,
    pub max_chunk_bytes: usize,
    pub outbound_queue_capacity: usize,
    pub inbound_high_water_bytes: usize,
    pub inbound_high_water_frames: usize,
    pub inbound_low_water_bytes: usize,
    pub inbound_low_water_frames: usize,
    pub inbound_max_bytes: usize,
    pub inbound_max_frames: usize,
    pub control_command_timeout: Duration,
    pub ready_timeout: Duration,
    pub abort_command_timeout: Duration,
    pub max_pending_host_tool_calls: usize,
    pub host_tool_call_timeout: Duration,
}

impl Default for RpcLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: MAX_FRAME_BYTES,
            max_reassembled_bytes: MAX_REASSEMBLED_BYTES,
            max_in_flight_reassemblies: MAX_IN_FLIGHT_REASSEMBLIES,
            max_host_command_bytes: MAX_HOST_COMMAND_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
            outbound_queue_capacity: OUTBOUND_QUEUE_CAPACITY,
            inbound_high_water_bytes: INBOUND_HIGH_WATER_BYTES,
            inbound_high_water_frames: INBOUND_HIGH_WATER_FRAMES,
            inbound_low_water_bytes: INBOUND_LOW_WATER_BYTES,
            inbound_low_water_frames: INBOUND_LOW_WATER_FRAMES,
            inbound_max_bytes: INBOUND_MAX_BYTES,
            inbound_max_frames: INBOUND_MAX_FRAMES,
            control_command_timeout: CONTROL_COMMAND_TIMEOUT,
            ready_timeout: READY_TIMEOUT,
            abort_command_timeout: ABORT_COMMAND_TIMEOUT,
            max_pending_host_tool_calls: MAX_PENDING_HOST_TOOL_CALLS,
            host_tool_call_timeout: HOST_TOOL_CALL_TIMEOUT,
        }
    }
}
