//! Bounded inbound event queue with byte and frame accounting.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::rpc::error::{FramingFailure, QueueDirection, RpcFailure};
use crate::rpc::limits::RpcLimits;

struct Entry {
    frame: Value,
    bytes: usize,
}

struct QueueState {
    frames: VecDeque<Entry>,
    bytes: usize,
    closed: bool,
    failure: Option<RpcFailure>,
    paused: bool,
}

/// Bounded queue for inbound RPC frames.
pub struct BoundedEventQueue {
    state: Mutex<QueueState>,
    available: Condvar,
    max_bytes: usize,
    max_frames: usize,
    high_water_bytes: usize,
    high_water_frames: usize,
    low_water_bytes: usize,
    low_water_frames: usize,
}

impl BoundedEventQueue {
    pub fn new(limits: &RpcLimits) -> Self {
        Self {
            state: Mutex::new(QueueState {
                frames: VecDeque::new(),
                bytes: 0,
                closed: false,
                failure: None,
                paused: false,
            }),
            available: Condvar::new(),
            max_bytes: limits.inbound_max_bytes,
            max_frames: limits.inbound_max_frames,
            high_water_bytes: limits.inbound_high_water_bytes,
            high_water_frames: limits.inbound_high_water_frames,
            low_water_bytes: limits.inbound_low_water_bytes,
            low_water_frames: limits.inbound_low_water_frames,
        }
    }

    pub fn try_push(&self, frame: Value) -> Result<(), RpcFailure> {
        let bytes = serde_json::to_vec(&frame)
            .map_err(|_| RpcFailure::Framing(FramingFailure::MalformedJson))?
            .len();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(failure) = &state.failure {
            return Err(failure.clone());
        }
        if state.closed {
            return Err(RpcFailure::Disposed);
        }

        let next_frames = state.frames.len() + 1;
        let next_bytes = state.bytes.saturating_add(bytes);
        if next_frames > self.max_frames || next_bytes > self.max_bytes {
            return Err(RpcFailure::QueueOverflow {
                direction: QueueDirection::Inbound,
            });
        }
        state.frames.push_back(Entry { frame, bytes });
        state.bytes = next_bytes;
        drop(state);
        self.available.notify_all();
        Ok(())
    }

    pub fn recv(&self) -> Result<Value, RpcFailure> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(entry) = state.frames.pop_front() {
                state.bytes -= entry.bytes;
                drop(state);
                self.available.notify_all();
                return Ok(entry.frame);
            }
            if let Some(failure) = &state.failure {
                return Err(failure.clone());
            }
            if state.closed {
                return Err(RpcFailure::ProcessExited { code: None });
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<Value>, RpcFailure> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(entry) = state.frames.pop_front() {
                state.bytes -= entry.bytes;
                drop(state);
                self.available.notify_all();
                return Ok(Some(entry.frame));
            }
            if let Some(failure) = &state.failure {
                return Err(failure.clone());
            }
            if state.closed {
                return Err(RpcFailure::ProcessExited { code: None });
            }
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(None);
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let (guard, _) = self
                        .available
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state = guard;
                }
                None => {
                    state = self
                        .available
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }

    pub fn close_with_failure(&self, failure: RpcFailure) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.failure.is_none() {
            state.failure = Some(failure);
        }
        state.closed = true;
        drop(state);
        self.available.notify_all();
    }

    pub fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
        drop(state);
        self.available.notify_all();
    }

    pub fn wait_until_below_high_water(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if state.closed || state.failure.is_some() {
                state.paused = false;
                return false;
            }
            let at_high_water = state.bytes >= self.high_water_bytes
                || state.frames.len() >= self.high_water_frames;
            if !at_high_water {
                state.paused = false;
                return true;
            }
            state.paused = true;
            while state.bytes >= self.low_water_bytes || state.frames.len() >= self.low_water_frames
            {
                if state.closed || state.failure.is_some() {
                    state.paused = false;
                    return false;
                }
                state = self
                    .available
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }

    pub fn is_paused(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paused
    }

    pub fn len_frames(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .frames
            .len()
    }

    pub fn len_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bytes
    }
}
