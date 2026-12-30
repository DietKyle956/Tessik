//! WebSocket transport for live Hub events.
//!
//! `/ws` upgrades before validating the loopback `Host`, the exact `Origin`
//! allowlist, and the single bearer token; forbidden and unauthenticated
//! clients receive WebSocket close frames 4403 and 4401 instead of HTTP
//! responses. After authentication the first frame must be a valid `hello`.
//! The publisher subscription is established before the snapshot read so
//! replay and live delivery hand off with no gaps or duplicates; replay reads
//! are bounded by event count and serialized bytes, and every outbound frame
//! is capped at [`MAX_WS_FRAME_BYTES`].

use std::collections::BTreeSet;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{Map, Value};
use tessik_contract::{
    ErrorBody, ErrorCode, ErrorFrame, Event, EventFrame, PROTOCOL_VERSION, ResyncReason,
    ResyncRequiredFrame, Sequence, ServerFrame, ServerFrameKind, WS_CLOSE_FORBIDDEN,
    WS_CLOSE_PROTOCOL_INCOMPATIBLE, WS_CLOSE_UNAUTHORIZED, WelcomeFrame, protocol_major_matches,
};
use tessik_core::{
    MAX_MISSED_PONGS, MAX_REPLAY_BATCH_BYTES, MAX_REPLAY_BATCH_EVENTS, MAX_STREAM_SUBSCRIPTIONS,
    MAX_WS_FRAME_BYTES, WS_PING_INTERVAL_SECONDS,
};
use tessik_store::{EventsQuery, SnapshotData};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Interval, MissedTickBehavior};

use crate::logging::RequestId;
use crate::server::{
    AppState, authorization_header_valid, event_from_stored, host_header_valid, origin_header_valid,
};

/// Normal WebSocket closure code used for resync and keepalive termination.
const WS_CLOSE_NORMAL: u16 = 1000;
/// Close code for an inbound frame or message above the WebSocket cap.
const WS_CLOSE_TOO_LARGE: u16 = 1009;

/// Debug-build-only ping interval override used by the real-binary smoke
/// suite. Production always uses [`WS_PING_INTERVAL_SECONDS`].
fn ping_interval() -> Duration {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("TESSIK_TEST_WS_PING_INTERVAL_MS")
            && let Ok(millis) = raw.parse::<u64>()
            && millis > 0
        {
            return Duration::from_millis(millis);
        }
    }
    Duration::from_secs(WS_PING_INTERVAL_SECONDS)
}

/// Upgrades `/ws` and enforces the configured frame and message caps.
pub(crate) async fn ws_handler(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_frame_size(MAX_WS_FRAME_BYTES)
        .max_message_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            serve_connection(socket, state, headers, request_id).await;
        })
}

/// Runs one authenticated WebSocket connection from validation through live
/// event delivery.
async fn serve_connection(
    mut socket: WebSocket,
    state: AppState,
    headers: HeaderMap,
    request_id: RequestId,
) {
    let _ = state
        .logger
        .log_ws_event(&request_id, "info", "ws_connection", Some("opened"));
    if !host_header_valid(&headers, &state.expected_host)
        || !origin_header_valid(&headers, state.dev_origin.as_deref())
    {
        let _ = state
            .logger
            .log_ws_event(&request_id, "warn", "ws_rejected", Some("forbidden"));
        close_socket(&mut socket, WS_CLOSE_FORBIDDEN, "forbidden").await;
        return;
    }
    if !authorization_header_valid(&headers, &state.token) {
        let _ = state
            .logger
            .log_ws_event(&request_id, "warn", "ws_rejected", Some("unauthorized"));
        close_socket(&mut socket, WS_CLOSE_UNAUTHORIZED, "unauthorized").await;
        return;
    }

    let mut ping_timer = tokio::time::interval(ping_interval());
    ping_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Consume the immediate first tick so the first Ping follows one full
    // interval.
    ping_timer.tick().await;
    let mut keepalive = KeepaliveState::default();

    let Some((live, cursor)) = perform_handshake(
        &mut socket,
        &state,
        &request_id,
        &mut ping_timer,
        &mut keepalive,
    )
    .await
    else {
        let _ =
            state
                .logger
                .log_ws_event(&request_id, "info", "ws_closed", Some("handshake_ended"));
        return;
    };

    run_live(
        &mut socket,
        &state,
        &request_id,
        live,
        cursor,
        &mut ping_timer,
        &mut keepalive,
    )
    .await;
    let _ = state
        .logger
        .log_ws_event(&request_id, "info", "ws_closed", Some("ended"));
}

/// Validates the hello handshake, sends welcome, replays committed events,
/// and returns the live receiver plus the sequence cursor. Returns `None`
/// when the connection is closed (fatal rejection or transport end).
async fn perform_handshake(
    socket: &mut WebSocket,
    state: &AppState,
    request_id: &RequestId,
    ping_timer: &mut Interval,
    keepalive: &mut KeepaliveState,
) -> Option<(Receiver<Event>, u64)> {
    loop {
        tokio::select! {
            _ = ping_timer.tick() => {
                if !keepalive_tick(socket, keepalive).await {
                    return None;
                }
            }
            incoming = socket.recv() => {
                let message = match receive_message(incoming) {
                    Incoming::Message(message) => message,
                    Incoming::TooLarge => {
                        let _ = state.logger.log_ws_event(
                            request_id,
                            "warn",
                            "ws_error",
                            Some("frame_too_large"),
                        );
                        close_socket(socket, WS_CLOSE_TOO_LARGE, "frame too large").await;
                        return None;
                    }
                    Incoming::Closed => return None,
                };
                match message {
                    Message::Text(text) => {
                        let value = match serde_json::from_str::<Value>(text.as_str()) {
                            Ok(value) => value,
                            Err(_) => {
                                if send_error(
                                    socket,
                                    request_id,
                                    ErrorCode::InvalidCommand,
                                    "invalid frame",
                                )
                                .await
                                .is_err()
                                {
                                    return None;
                                }
                                continue;
                            }
                        };
                        let Some(object) = value.as_object() else {
                            if send_error(
                                socket,
                                request_id,
                                ErrorCode::InvalidCommand,
                                "invalid frame",
                            )
                            .await
                            .is_err()
                            {
                                return None;
                            }
                            continue;
                        };
                        let kind = object.get("kind").and_then(Value::as_str);
                        if kind != Some("hello") {
                            if send_error(
                                socket,
                                request_id,
                                ErrorCode::InvalidCommand,
                                "expected hello frame",
                            )
                            .await
                            .is_err()
                            {
                                return None;
                            }
                            continue;
                        }

                        // Subscribe before reading the snapshot so events
                        // committed during replay are queued for the live
                        // handoff and deduplicated by sequence cursor.
                        let live = state.publisher.subscribe();
                        let snapshot = match read_snapshot(state).await {
                            Ok(snapshot) => snapshot,
                            Err(()) => {
                                let _ = state.logger.log_ws_event(
                                    request_id,
                                    "warn",
                                    "ws_error",
                                    Some("internal"),
                                );
                                let _ = send_error(
                                    socket,
                                    request_id,
                                    ErrorCode::Internal,
                                    "internal error",
                                )
                                .await;
                                close_socket(socket, WS_CLOSE_NORMAL, "internal error").await;
                                return None;
                            }
                        };
                        let current_seq = match Sequence::try_from(snapshot.seq) {
                            Ok(seq) => seq,
                            Err(_) => {
                                let _ = state.logger.log_ws_event(
                                    request_id,
                                    "warn",
                                    "ws_error",
                                    Some("internal"),
                                );
                                let _ = send_error(
                                    socket,
                                    request_id,
                                    ErrorCode::Internal,
                                    "internal error",
                                )
                                .await;
                                close_socket(socket, WS_CLOSE_NORMAL, "internal error").await;
                                return None;
                            }
                        };
                        let after_seq = match classify_hello(
                            object,
                            &snapshot.record_id,
                            u64::from(current_seq),
                        ) {
                            Ok(after_seq) => after_seq,
                            Err(rejection) => {
                                let outcome = match rejection {
                                    HelloRejection::ProtocolIncompatible => {
                                        "protocol_incompatible"
                                    }
                                    HelloRejection::Resync(_) => "resync_required",
                                };
                                let _ = state.logger.log_ws_event(
                                    request_id,
                                    "warn",
                                    "ws_rejected",
                                    Some(outcome),
                                );
                                send_hello_rejection(socket, request_id, rejection).await;
                                return None;
                            }
                        };

                        let welcome = ServerFrame::Welcome(WelcomeFrame {
                            kind: ServerFrameKind::Welcome,
                            protocol_version: PROTOCOL_VERSION.to_string(),
                            record_id: snapshot.record_id,
                            seq: current_seq,
                        });
                        if send_server_frame(socket, &welcome).await.is_err() {
                            return None;
                        }

                        let mut cursor = u64::from(after_seq);
                        if send_replay(socket, state, u64::from(current_seq), &mut cursor)
                            .await
                            .is_err()
                        {
                            let _ = state.logger.log_ws_event(
                                request_id,
                                "warn",
                                "ws_error",
                                Some("internal"),
                            );
                            let _ = send_error(
                                socket,
                                request_id,
                                ErrorCode::Internal,
                                "internal error",
                            )
                            .await;
                            close_socket(socket, WS_CLOSE_NORMAL, "internal error").await;
                            return None;
                        }
                        return Some((live, cursor));
                    }
                    Message::Binary(_) => {
                        if send_error(
                            socket,
                            request_id,
                            ErrorCode::InvalidCommand,
                            "invalid frame",
                        )
                        .await
                        .is_err()
                        {
                            return None;
                        }
                    }
                    Message::Pong(_) => keepalive.on_pong(),
                    Message::Ping(_) => {}
                    Message::Close(_) => return None,
                }
            }
        }
    }
}

/// Delivers live published events and handles post-handshake client frames.
async fn run_live(
    socket: &mut WebSocket,
    state: &AppState,
    request_id: &RequestId,
    mut live: Receiver<Event>,
    mut cursor: u64,
    ping_timer: &mut Interval,
    keepalive: &mut KeepaliveState,
) {
    let mut subscriptions = BTreeSet::new();
    loop {
        tokio::select! {
            _ = ping_timer.tick() => {
                if !keepalive_tick(socket, keepalive).await {
                    return;
                }
            }
            incoming = socket.recv() => {
                let message = match receive_message(incoming) {
                    Incoming::Message(message) => message,
                    Incoming::TooLarge => {
                        let _ = state.logger.log_ws_event(
                            request_id,
                            "warn",
                            "ws_error",
                            Some("frame_too_large"),
                        );
                        close_socket(socket, WS_CLOSE_TOO_LARGE, "frame too large").await;
                        return;
                    }
                    Incoming::Closed => return,
                };
                match message {
                    Message::Text(text) => {
                        if !handle_live_text(
                            socket,
                            request_id,
                            text.as_str(),
                            &mut subscriptions,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    Message::Binary(_) => {
                        if send_error(
                            socket,
                            request_id,
                            ErrorCode::InvalidCommand,
                            "invalid frame",
                        )
                        .await
                        .is_err()
                        {
                            return;
                        }
                    }
                    Message::Pong(_) => keepalive.on_pong(),
                    Message::Ping(_) => {}
                    Message::Close(_) => return,
                }
            }
            published = live.recv() => {
                match published {
                    Ok(event) => {
                        let seq = u64::from(event.seq);
                        match classify_live_seq(seq, cursor) {
                            LiveSeqDecision::Ignore => {}
                            LiveSeqDecision::Gap => {
                                let _ = state.logger.log_ws_event(
                                    request_id,
                                    "warn",
                                    "ws_error",
                                    Some("gap_detected"),
                                );
                                let _ = send_resync(socket, ResyncReason::GapDetected).await;
                                close_socket(socket, WS_CLOSE_NORMAL, "resync required").await;
                                return;
                            }
                            LiveSeqDecision::Deliver => {
                                let frame = match serialize_event_frame(event) {
                                    Ok(frame) => frame,
                                    Err(()) => {
                                        let _ = state.logger.log_ws_event(
                                            request_id,
                                            "warn",
                                            "ws_error",
                                            Some("internal"),
                                        );
                                        let _ = send_error(
                                            socket,
                                            request_id,
                                            ErrorCode::Internal,
                                            "internal error",
                                        )
                                        .await;
                                        close_socket(socket, WS_CLOSE_NORMAL, "internal error")
                                            .await;
                                        return;
                                    }
                                };
                                if send_text(socket, frame).await.is_err() {
                                    return;
                                }
                                cursor = seq;
                            }
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _ = state.logger.log_ws_event(
                            request_id,
                            "warn",
                            "ws_error",
                            Some("lagged"),
                        );
                        let _ = send_resync(socket, ResyncReason::GapDetected).await;
                        close_socket(socket, WS_CLOSE_NORMAL, "resync required").await;
                        return;
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        }
    }
}

/// Outcome of one inbound WebSocket receive attempt.
enum Incoming {
    Message(Message),
    TooLarge,
    Closed,
}

/// Classifies a received message result, distinguishing an oversized frame
/// or message (which must close with 1009) from transport end or errors.
fn receive_message(incoming: Option<Result<Message, axum::Error>>) -> Incoming {
    match incoming {
        Some(Ok(message)) => Incoming::Message(message),
        Some(Err(error)) if error.to_string().contains("Message too long") => Incoming::TooLarge,
        _ => Incoming::Closed,
    }
}

/// Handles one client text frame after the handshake. Returns `false` only
/// when the outbound socket failed and the loop must end.
async fn handle_live_text(
    socket: &mut WebSocket,
    request_id: &RequestId,
    text: &str,
    subscriptions: &mut BTreeSet<String>,
) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "invalid frame",
        )
        .await
        .is_ok();
    };
    let Some(object) = value.as_object() else {
        return send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "invalid frame",
        )
        .await
        .is_ok();
    };
    let Some(kind) = object.get("kind").and_then(Value::as_str) else {
        return send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "invalid frame",
        )
        .await
        .is_ok();
    };

    match kind {
        "hello" => send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "unexpected hello frame",
        )
        .await
        .is_ok(),
        "subscribe_stream" => handle_subscribe(socket, request_id, object, subscriptions).await,
        "unsubscribe_stream" => handle_unsubscribe(socket, request_id, object, subscriptions).await,
        _ => send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "unknown client frame kind",
        )
        .await
        .is_ok(),
    }
}

async fn handle_subscribe(
    socket: &mut WebSocket,
    request_id: &RequestId,
    object: &Map<String, Value>,
    subscriptions: &mut BTreeSet<String>,
) -> bool {
    let Some(stream_id) = non_empty_str(object.get("streamId")) else {
        return send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "streamId must not be empty",
        )
        .await
        .is_ok();
    };
    if subscriptions.contains(stream_id) {
        return send_error(
            socket,
            request_id,
            ErrorCode::Conflict,
            "streamId already subscribed",
        )
        .await
        .is_ok();
    }
    if subscriptions.len() >= MAX_STREAM_SUBSCRIPTIONS {
        return send_error(
            socket,
            request_id,
            ErrorCode::SubscriptionLimit,
            "stream subscription limit reached",
        )
        .await
        .is_ok();
    }
    if !valid_session_topic(object.get("topic")) {
        return send_error(
            socket,
            request_id,
            ErrorCode::UnsupportedTopic,
            "unsupported stream topic",
        )
        .await
        .is_ok();
    }
    subscriptions.insert(stream_id.to_string());
    true
}

async fn handle_unsubscribe(
    socket: &mut WebSocket,
    request_id: &RequestId,
    object: &Map<String, Value>,
    subscriptions: &mut BTreeSet<String>,
) -> bool {
    let Some(stream_id) = non_empty_str(object.get("streamId")) else {
        return send_error(
            socket,
            request_id,
            ErrorCode::InvalidCommand,
            "streamId must not be empty",
        )
        .await
        .is_ok();
    };
    if subscriptions.remove(stream_id) {
        true
    } else {
        send_error(
            socket,
            request_id,
            ErrorCode::NotFound,
            "stream subscription not found",
        )
        .await
        .is_ok()
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    let value = value?.as_str()?;
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Only the reserved `session` topic with a non-empty session id is valid.
fn valid_session_topic(value: Option<&Value>) -> bool {
    let Some(object) = value.and_then(Value::as_object) else {
        return false;
    };
    if object.get("kind").and_then(Value::as_str) != Some("session") {
        return false;
    }
    non_empty_str(object.get("sessionId")).is_some()
}

/// Keepalive ping/pong state machine. A ping is sent on each tick; each tick
/// that finds the previous ping still unanswered counts as one missed Pong,
/// and any Pong resets the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct KeepaliveState {
    awaiting_pong: bool,
    missed_pongs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepaliveAction {
    SendPing,
    Close,
}

impl KeepaliveState {
    fn on_pong(&mut self) {
        self.awaiting_pong = false;
        self.missed_pongs = 0;
    }

    fn on_ping_tick(&mut self) -> KeepaliveAction {
        if self.awaiting_pong {
            self.missed_pongs = self.missed_pongs.saturating_add(1);
            if self.missed_pongs >= MAX_MISSED_PONGS {
                return KeepaliveAction::Close;
            }
        }
        self.awaiting_pong = true;
        KeepaliveAction::SendPing
    }
}

async fn keepalive_tick(socket: &mut WebSocket, keepalive: &mut KeepaliveState) -> bool {
    match keepalive.on_ping_tick() {
        KeepaliveAction::SendPing => socket.send(Message::Ping(Bytes::new())).await.is_ok(),
        KeepaliveAction::Close => {
            close_socket(socket, WS_CLOSE_NORMAL, "keepalive timeout").await;
            false
        }
    }
}

/// Handshake rejection outcome derived purely from the hello frame and the
/// current snapshot sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelloRejection {
    ProtocolIncompatible,
    Resync(ResyncReason),
}

/// Validates hello fields in contract order: protocol major, record id, then
/// cursor validity and range.
fn classify_hello(
    object: &Map<String, Value>,
    expected_record_id: &str,
    current_seq: u64,
) -> Result<Sequence, HelloRejection> {
    let Some(protocol_version) = object.get("protocolVersion").and_then(Value::as_str) else {
        return Err(HelloRejection::ProtocolIncompatible);
    };
    if !protocol_major_matches(protocol_version) {
        return Err(HelloRejection::ProtocolIncompatible);
    }
    let record_id = object.get("recordId").and_then(Value::as_str);
    if record_id != Some(expected_record_id) {
        return Err(HelloRejection::Resync(ResyncReason::RecordMismatch));
    }
    classify_after_seq(object.get("afterSeq"), current_seq).map_err(HelloRejection::Resync)
}

/// Parses `afterSeq` strictly as a non-negative sequence number within the
/// current snapshot range.
fn classify_after_seq(value: Option<&Value>, current_seq: u64) -> Result<Sequence, ResyncReason> {
    let Some(value) = value else {
        return Err(ResyncReason::InvalidCursor);
    };
    let Some(raw) = value.as_u64() else {
        return Err(ResyncReason::InvalidCursor);
    };
    let Ok(seq) = Sequence::try_from(raw) else {
        return Err(ResyncReason::InvalidCursor);
    };
    if raw > current_seq {
        return Err(ResyncReason::CursorOutOfRange);
    }
    Ok(seq)
}

async fn send_hello_rejection(
    socket: &mut WebSocket,
    request_id: &RequestId,
    rejection: HelloRejection,
) {
    match rejection {
        HelloRejection::ProtocolIncompatible => {
            let message = format!(
                "protocol version incompatible; Hub protocol version is {PROTOCOL_VERSION}"
            );
            let _ = send_error(socket, request_id, ErrorCode::ProtocolIncompatible, message).await;
            close_socket(
                socket,
                WS_CLOSE_PROTOCOL_INCOMPATIBLE,
                "protocol incompatible",
            )
            .await;
        }
        HelloRejection::Resync(reason) => {
            let _ = send_resync(socket, reason).await;
            close_socket(socket, WS_CLOSE_NORMAL, "resync required").await;
        }
    }
}

/// Live sequence decision relative to the last delivered cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveSeqDecision {
    Ignore,
    Deliver,
    Gap,
}

fn classify_live_seq(event_seq: u64, cursor: u64) -> LiveSeqDecision {
    if event_seq <= cursor {
        LiveSeqDecision::Ignore
    } else if event_seq == cursor.saturating_add(1) {
        LiveSeqDecision::Deliver
    } else {
        LiveSeqDecision::Gap
    }
}

/// One serialized replay frame paired with its sequence for cursor updates.
struct ReplayFrame {
    seq: u64,
    text: String,
}

/// Splits serialized frames into batches bounded by event count and total
/// serialized bytes. Every individual frame must fit the WebSocket frame cap.
fn split_replay_batches(frames: Vec<ReplayFrame>) -> Result<Vec<Vec<ReplayFrame>>, ()> {
    let mut batches = Vec::new();
    let mut batch: Vec<ReplayFrame> = Vec::new();
    let mut batch_bytes = 0usize;

    for frame in frames {
        let frame_bytes = frame.text.len();
        if frame_bytes > MAX_WS_FRAME_BYTES {
            return Err(());
        }
        let full = batch.len() >= MAX_REPLAY_BATCH_EVENTS
            || (!batch.is_empty() && batch_bytes + frame_bytes > MAX_REPLAY_BATCH_BYTES);
        if full {
            batches.push(std::mem::take(&mut batch));
            batch_bytes = 0;
        }
        batch_bytes += frame_bytes;
        batch.push(frame);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    Ok(batches)
}

async fn read_snapshot(state: &AppState) -> Result<SnapshotData, ()> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.snapshot())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

/// Replays every committed event with `after_seq < seq <= current_seq` in
/// ascending order, reading at most one replay batch of events per store
/// query and writing in count/byte bounded chunks.
async fn send_replay(
    socket: &mut WebSocket,
    state: &AppState,
    current_seq: u64,
    cursor: &mut u64,
) -> Result<(), ()> {
    let limit = u32::try_from(MAX_REPLAY_BATCH_EVENTS).map_err(|_| ())?;

    while *cursor < current_seq {
        let before_seq = current_seq.checked_add(1).ok_or(())?;
        let query = EventsQuery {
            after_seq: Some(*cursor),
            before_seq: Some(before_seq),
            limit,
            ..EventsQuery::default()
        };
        let store = state.store.clone();
        let stored = tokio::task::spawn_blocking(move || store.events(&query))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        if stored.is_empty() {
            break;
        }

        let mut frames = Vec::with_capacity(stored.len());
        for stored_event in stored {
            let seq = stored_event.seq;
            let event = event_from_stored(stored_event)?;
            let text = serialize_event_frame(event)?;
            frames.push(ReplayFrame { seq, text });
        }
        for batch in split_replay_batches(frames)? {
            for frame in batch {
                send_text(socket, frame.text).await?;
                *cursor = frame.seq;
            }
        }
    }
    Ok(())
}

fn serialize_event_frame(event: Event) -> Result<String, ()> {
    serde_json::to_string(&ServerFrame::Event(EventFrame {
        kind: ServerFrameKind::Event,
        event,
    }))
    .map_err(|_| ())
}

async fn send_server_frame(socket: &mut WebSocket, frame: &ServerFrame) -> Result<(), ()> {
    let text = serde_json::to_string(frame).map_err(|_| ())?;
    send_text(socket, text).await
}

async fn send_error(
    socket: &mut WebSocket,
    request_id: &RequestId,
    code: ErrorCode,
    message: impl Into<String>,
) -> Result<(), ()> {
    let frame = ServerFrame::Error(ErrorFrame {
        kind: ServerFrameKind::Error,
        error: ErrorBody {
            code,
            message: message.into(),
            request_id: Some(request_id.as_str().to_string()),
            retryable: false,
            details: None,
        },
    });
    send_server_frame(socket, &frame).await
}

async fn send_resync(socket: &mut WebSocket, reason: ResyncReason) -> Result<(), ()> {
    let frame = ServerFrame::ResyncRequired(ResyncRequiredFrame {
        kind: ServerFrameKind::ResyncRequired,
        reason,
    });
    send_server_frame(socket, &frame).await
}

async fn send_text(socket: &mut WebSocket, text: String) -> Result<(), ()> {
    if text.len() > MAX_WS_FRAME_BYTES {
        return Err(());
    }
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}

async fn close_socket(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let frame = Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }));
    let _ = socket.send(frame).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keepalive_closes_after_two_missed_pongs() {
        let mut keepalive = KeepaliveState::default();
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::Close);
    }

    #[test]
    fn keepalive_any_pong_resets_missed_count() {
        let mut keepalive = KeepaliveState::default();
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        keepalive.on_pong();
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::SendPing);
        assert_eq!(keepalive.on_ping_tick(), KeepaliveAction::Close);
    }

    fn replay_frames(lengths: &[usize]) -> Vec<ReplayFrame> {
        lengths
            .iter()
            .enumerate()
            .map(|(index, &length)| ReplayFrame {
                seq: index as u64 + 1,
                text: "x".repeat(length),
            })
            .collect()
    }

    #[test]
    fn replay_batches_split_at_event_limit() {
        let frames = replay_frames(&[2; 600]);
        let batches = split_replay_batches(frames).expect("frames fit");
        let lengths: Vec<usize> = batches.iter().map(Vec::len).collect();
        assert_eq!(
            lengths,
            vec![
                MAX_REPLAY_BATCH_EVENTS,
                MAX_REPLAY_BATCH_EVENTS,
                600 - 2 * MAX_REPLAY_BATCH_EVENTS
            ]
        );
    }

    #[test]
    fn replay_batches_split_at_byte_limit() {
        let half = MAX_REPLAY_BATCH_BYTES / 2;
        let batches = split_replay_batches(replay_frames(&[half, half, 1])).expect("frames fit");
        let lengths: Vec<usize> = batches.iter().map(Vec::len).collect();
        assert_eq!(lengths, vec![2, 1]);

        let batches =
            split_replay_batches(replay_frames(&[MAX_REPLAY_BATCH_BYTES, 1])).expect("frames fit");
        let lengths: Vec<usize> = batches.iter().map(Vec::len).collect();
        assert_eq!(lengths, vec![1, 1]);
    }

    #[test]
    fn replay_rejects_frame_above_websocket_cap() {
        assert!(split_replay_batches(replay_frames(&[MAX_WS_FRAME_BYTES + 1])).is_err());
    }

    #[test]
    fn after_seq_classification_maps_resync_reasons() {
        assert_eq!(
            classify_after_seq(None, 10),
            Err(ResyncReason::InvalidCursor)
        );
        assert_eq!(
            classify_after_seq(Some(&json!(-1)), 10),
            Err(ResyncReason::InvalidCursor)
        );
        assert_eq!(
            classify_after_seq(Some(&json!(1.5)), 10),
            Err(ResyncReason::InvalidCursor)
        );
        assert_eq!(
            classify_after_seq(Some(&json!(u64::MAX)), 10),
            Err(ResyncReason::InvalidCursor)
        );
        assert_eq!(
            classify_after_seq(Some(&json!("5")), 10),
            Err(ResyncReason::InvalidCursor)
        );
        assert_eq!(
            classify_after_seq(Some(&json!(10)), 10),
            Ok(Sequence::try_from(10u64).expect("sequence fits"))
        );
        assert_eq!(
            classify_after_seq(Some(&json!(11)), 10),
            Err(ResyncReason::CursorOutOfRange)
        );
    }

    fn hello_object() -> Map<String, Value> {
        json!({
            "kind": "hello",
            "protocolVersion": "1.0.0",
            "recordId": "record-1",
            "afterSeq": 4
        })
        .as_object()
        .expect("hello object")
        .clone()
    }

    #[test]
    fn hello_classification_maps_version_record_and_cursor_failures() {
        let object = hello_object();
        assert_eq!(
            classify_hello(&object, "record-1", 10),
            Ok(Sequence::try_from(4u64).expect("sequence fits"))
        );

        let mut wrong_major = object.clone();
        wrong_major.insert("protocolVersion".to_string(), json!("2.0.0"));
        assert_eq!(
            classify_hello(&wrong_major, "record-1", 10),
            Err(HelloRejection::ProtocolIncompatible)
        );

        let mut unparseable_version = object.clone();
        unparseable_version.insert("protocolVersion".to_string(), json!("1.0"));
        assert_eq!(
            classify_hello(&unparseable_version, "record-1", 10),
            Err(HelloRejection::ProtocolIncompatible)
        );

        let mut missing_version = object.clone();
        missing_version.remove("protocolVersion");
        assert_eq!(
            classify_hello(&missing_version, "record-1", 10),
            Err(HelloRejection::ProtocolIncompatible)
        );

        let mut minor_bump = object.clone();
        minor_bump.insert("protocolVersion".to_string(), json!("1.9.9"));
        assert_eq!(
            classify_hello(&minor_bump, "record-1", 10),
            Ok(Sequence::try_from(4u64).expect("sequence fits"))
        );

        let mut wrong_record = object.clone();
        wrong_record.insert("recordId".to_string(), json!("record-2"));
        assert_eq!(
            classify_hello(&wrong_record, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::RecordMismatch))
        );

        let mut missing_record = object.clone();
        missing_record.remove("recordId");
        assert_eq!(
            classify_hello(&missing_record, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::RecordMismatch))
        );

        let mut non_string_record = object.clone();
        non_string_record.insert("recordId".to_string(), json!(5));
        assert_eq!(
            classify_hello(&non_string_record, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::RecordMismatch))
        );

        let mut missing_cursor = object.clone();
        missing_cursor.remove("afterSeq");
        assert_eq!(
            classify_hello(&missing_cursor, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::InvalidCursor))
        );

        let mut negative_cursor = object.clone();
        negative_cursor.insert("afterSeq".to_string(), json!(-3));
        assert_eq!(
            classify_hello(&negative_cursor, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::InvalidCursor))
        );

        let mut overflow_cursor = object.clone();
        overflow_cursor.insert("afterSeq".to_string(), json!(u64::MAX));
        assert_eq!(
            classify_hello(&overflow_cursor, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::InvalidCursor))
        );

        let mut out_of_range = object.clone();
        out_of_range.insert("afterSeq".to_string(), json!(11));
        assert_eq!(
            classify_hello(&out_of_range, "record-1", 10),
            Err(HelloRejection::Resync(ResyncReason::CursorOutOfRange))
        );
    }

    #[test]
    fn live_sequence_classification_ignores_duplicates_and_flags_gaps() {
        assert_eq!(classify_live_seq(4, 5), LiveSeqDecision::Ignore);
        assert_eq!(classify_live_seq(5, 5), LiveSeqDecision::Ignore);
        assert_eq!(classify_live_seq(6, 5), LiveSeqDecision::Deliver);
        assert_eq!(classify_live_seq(7, 5), LiveSeqDecision::Gap);
    }
}
