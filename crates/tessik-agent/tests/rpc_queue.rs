use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tessik_agent::rpc::error::{QueueDirection, RpcFailure};
use tessik_agent::rpc::limits::RpcLimits;
use tessik_agent::rpc::queue::BoundedEventQueue;

fn serialized_len(frame: &Value) -> usize {
    serde_json::to_vec(frame).expect("serialize frame").len()
}

fn wait_until(deadline: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if predicate() {
            return true;
        }
        if started.elapsed() >= deadline {
            return false;
        }
        thread::yield_now();
    }
}

#[test]
fn try_push_and_recv_preserve_order_and_track_lengths() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    let first = json!({"type": "ready"});
    let second = json!({"type": "get_state_result", "value": 2});
    let expected_bytes = serialized_len(&first) + serialized_len(&second);

    assert_eq!(queue.len_frames(), 0);
    assert_eq!(queue.len_bytes(), 0);
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.len_frames(), 1);
    assert_eq!(queue.len_bytes(), serialized_len(&first));
    assert_eq!(queue.try_push(second.clone()), Ok(()));
    assert_eq!(queue.len_frames(), 2);
    assert_eq!(queue.len_bytes(), expected_bytes);

    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(queue.len_frames(), 1);
    assert_eq!(queue.recv(), Ok(second));
    assert_eq!(queue.len_frames(), 0);
    assert_eq!(queue.len_bytes(), 0);
}

#[test]
fn try_push_rejects_overflow_at_frame_cap_without_enqueuing() {
    let limits = RpcLimits {
        inbound_max_frames: 2,
        inbound_max_bytes: 1024,
        inbound_high_water_frames: 64,
        inbound_low_water_frames: 32,
        ..Default::default()
    };
    let queue = BoundedEventQueue::new(&limits);

    let first = json!({"type": "ready", "n": 1});
    let second = json!({"type": "ready", "n": 2});
    let third = json!({"type": "ready", "n": 3});
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.try_push(second.clone()), Ok(()));
    assert_eq!(
        queue.try_push(third),
        Err(RpcFailure::QueueOverflow {
            direction: QueueDirection::Inbound,
        })
    );
    assert_eq!(queue.len_frames(), 2);
    assert_eq!(
        queue.len_bytes(),
        serialized_len(&first) + serialized_len(&second)
    );

    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(queue.try_push(json!({"type": "ready", "n": 4})), Ok(()));
    assert_eq!(queue.recv(), Ok(second));
}

#[test]
fn try_push_rejects_overflow_at_byte_cap_without_enqueuing() {
    let first = json!({"type": "ready"});
    let first_len = serialized_len(&first);
    let small = json!({});
    let small_len = serialized_len(&small);
    assert_eq!(first_len, 16);
    assert_eq!(small_len, 2);

    let mut limits = RpcLimits::default();
    limits.inbound_max_frames = 16;
    limits.inbound_high_water_frames = 16;
    limits.inbound_low_water_frames = 8;
    limits.inbound_max_bytes = first_len + small_len - 1;
    limits.inbound_high_water_bytes = limits.inbound_max_bytes;
    limits.inbound_low_water_bytes = 1;
    let queue = BoundedEventQueue::new(&limits);

    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(
        queue.try_push(small.clone()),
        Err(RpcFailure::QueueOverflow {
            direction: QueueDirection::Inbound,
        })
    );
    assert_eq!(queue.len_frames(), 1);
    assert_eq!(queue.len_bytes(), first_len);

    limits.inbound_max_bytes = first_len + small_len;
    let queue = BoundedEventQueue::new(&limits);
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.try_push(small.clone()), Ok(()));
    assert_eq!(queue.len_frames(), 2);
    assert_eq!(queue.len_bytes(), first_len + small_len);
    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(queue.recv(), Ok(small));
}

#[test]
fn close_with_failure_drains_queued_frames_then_returns_failure() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    let first = json!({"type": "ready", "n": 1});
    let second = json!({"type": "ready", "n": 2});
    let failure = RpcFailure::ProcessExited { code: Some(7) };
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.try_push(second.clone()), Ok(()));

    queue.close_with_failure(failure.clone());
    assert_eq!(
        queue.try_push(json!({"type": "late"})),
        Err(failure.clone())
    );
    assert_eq!(queue.len_frames(), 2);
    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(queue.recv(), Ok(second));
    assert_eq!(queue.len_frames(), 0);
    assert_eq!(queue.len_bytes(), 0);
    assert_eq!(queue.recv(), Err(failure.clone()));
    assert_eq!(queue.recv(), Err(failure.clone()));
    assert_eq!(queue.recv_timeout(Duration::from_millis(5)), Err(failure));
}

#[test]
fn clean_close_drains_then_reports_process_exit_and_disposed() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    let frame = json!({"type": "ready"});
    assert_eq!(queue.try_push(frame.clone()), Ok(()));
    queue.close();
    assert_eq!(
        queue.try_push(json!({"type": "late"})),
        Err(RpcFailure::Disposed)
    );
    assert_eq!(queue.recv(), Ok(frame));
    let clean_exit = RpcFailure::ProcessExited { code: None };
    assert_eq!(queue.recv(), Err(clean_exit.clone()));
    assert_eq!(queue.recv(), Err(clean_exit.clone()));
    assert_eq!(
        queue.recv_timeout(Duration::from_millis(5)),
        Err(clean_exit)
    );
}

#[test]
fn recv_timeout_returns_none_when_empty_and_delivers_buffered_frames() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    assert_eq!(queue.recv_timeout(Duration::from_millis(10)), Ok(None));

    let frame = json!({"type": "ready"});
    assert_eq!(queue.try_push(frame.clone()), Ok(()));
    assert_eq!(queue.recv_timeout(Duration::from_secs(1)), Ok(Some(frame)));

    let failure = RpcFailure::ProcessExited { code: Some(9) };
    let queued = json!({"type": "get_state_result"});
    assert_eq!(queue.try_push(queued.clone()), Ok(()));
    queue.close_with_failure(failure.clone());
    assert_eq!(queue.recv_timeout(Duration::from_secs(1)), Ok(Some(queued)));
    assert_eq!(queue.recv_timeout(Duration::from_secs(1)), Err(failure));
}

#[test]
fn blocking_recv_wakes_on_push_and_terminal_states() {
    let queue = Arc::new(BoundedEventQueue::new(&RpcLimits::default()));
    let (started_tx, started_rx) = mpsc::channel();
    let receiver_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || {
        started_tx.send(()).expect("signal start");
        receiver_queue.recv()
    });
    started_rx.recv().expect("receiver started");
    let frame = json!({"type": "ready"});
    assert_eq!(queue.try_push(frame.clone()), Ok(()));
    assert_eq!(handle.join().expect("join receiver"), Ok(frame));

    let queue = Arc::new(BoundedEventQueue::new(&RpcLimits::default()));
    let (started_tx, started_rx) = mpsc::channel();
    let receiver_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || {
        started_tx.send(()).expect("signal start");
        receiver_queue.recv()
    });
    started_rx.recv().expect("receiver started");
    queue.close();
    assert_eq!(
        handle.join().expect("join receiver"),
        Err(RpcFailure::ProcessExited { code: None })
    );

    let queue = Arc::new(BoundedEventQueue::new(&RpcLimits::default()));
    let (started_tx, started_rx) = mpsc::channel();
    let receiver_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || {
        started_tx.send(()).expect("signal start");
        receiver_queue.recv()
    });
    started_rx.recv().expect("receiver started");
    let failure = RpcFailure::CommandTimeout {
        command: tessik_agent::rpc::error::CommandKind::GetState,
        timeout: Duration::from_millis(1),
    };
    queue.close_with_failure(failure.clone());
    assert_eq!(handle.join().expect("join receiver"), Err(failure));
}

#[test]
fn close_wakes_recv_timeout_waiter() {
    let queue = Arc::new(BoundedEventQueue::new(&RpcLimits::default()));
    let (started_tx, started_rx) = mpsc::channel();
    let receiver_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || {
        started_tx.send(()).expect("signal start");
        receiver_queue.recv_timeout(Duration::from_secs(30))
    });
    started_rx.recv().expect("receiver started");
    queue.close();
    assert_eq!(
        handle.join().expect("join receiver"),
        Err(RpcFailure::ProcessExited { code: None })
    );
}

#[test]
fn wait_until_below_high_water_returns_immediately_when_open_and_below_high_water() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    assert!(queue.wait_until_below_high_water());
    assert!(queue.wait_until_below_high_water());
    assert_eq!(queue.len_frames(), 0);
}

#[test]
fn wait_until_below_high_water_pauses_on_frame_high_water_and_resumes_at_low_water() {
    let limits = RpcLimits {
        inbound_high_water_frames: 2,
        inbound_low_water_frames: 1,
        inbound_high_water_bytes: 1000,
        inbound_low_water_bytes: 500,
        inbound_max_frames: 10,
        inbound_max_bytes: 1000,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    let first = json!({"n": 1});
    let second = json!({"n": 2});
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert!(queue.wait_until_below_high_water());
    assert_eq!(queue.try_push(second.clone()), Ok(()));

    let waiting_queue = Arc::clone(&queue);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let result = waiting_queue.wait_until_below_high_water();
        let _ = done_tx.send(result);
        result
    });
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the frame high-water mark"
    );

    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(
        done_rx.recv_timeout(Duration::from_millis(50)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "waiter resumed above the frame low-water mark"
    );

    assert_eq!(queue.recv(), Ok(second));
    assert!(
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("waiter resumed below low water")
    );
    assert!(handle.join().expect("join high-water waiter"));
}

#[test]
fn wait_until_below_high_water_blocks_until_frame_low_water() {
    let limits = RpcLimits {
        inbound_high_water_frames: 2,
        inbound_low_water_frames: 1,
        inbound_high_water_bytes: 1000,
        inbound_low_water_bytes: 500,
        inbound_max_frames: 10,
        inbound_max_bytes: 1000,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    let first = json!({"n": 1});
    let second = json!({"n": 2});
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.try_push(second.clone()), Ok(()));

    let waiting_queue = Arc::clone(&queue);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let result = waiting_queue.wait_until_below_high_water();
        let _ = done_tx.send(result);
        result
    });
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the high-water mark"
    );

    let (popped_first_tx, popped_first_rx) = mpsc::channel();
    let (allow_second_tx, allow_second_rx) = mpsc::channel();
    let popper_queue = Arc::clone(&queue);
    let popper = thread::spawn(move || {
        assert_eq!(popper_queue.recv(), Ok(first));
        popped_first_tx.send(()).expect("signal first pop");
        allow_second_rx.recv().expect("wait for second pop permit");
        assert_eq!(popper_queue.recv(), Ok(second));
    });
    popped_first_rx.recv().expect("first frame popped");
    assert_eq!(
        done_rx.recv_timeout(Duration::from_millis(50)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "waiter resumed before low water"
    );
    allow_second_tx.send(()).expect("permit second pop");
    assert!(
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("waiter resumed below low water")
    );
    assert!(waiter.join().expect("join high-water waiter"));
    popper.join().expect("join popper");
}

#[test]
fn wait_until_below_high_water_pauses_on_byte_high_water_and_resumes_at_low_water() {
    let sample = json!({"n": 0});
    let frame_len = serialized_len(&sample);
    let limits = RpcLimits {
        inbound_high_water_frames: 64,
        inbound_low_water_frames: 32,
        inbound_high_water_bytes: frame_len * 2,
        inbound_low_water_bytes: frame_len,
        inbound_max_frames: 10,
        inbound_max_bytes: 100,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    let first = json!({"n": 1});
    let second = json!({"n": 2});
    assert_eq!(serialized_len(&first), frame_len);
    assert_eq!(serialized_len(&second), frame_len);
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert!(queue.wait_until_below_high_water());
    assert_eq!(queue.try_push(second.clone()), Ok(()));
    assert_eq!(queue.len_bytes(), frame_len * 2);

    let waiting_queue = Arc::clone(&queue);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let result = waiting_queue.wait_until_below_high_water();
        let _ = done_tx.send(result);
        result
    });
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the byte high-water mark"
    );
    assert_eq!(queue.len_bytes(), frame_len * 2);

    assert_eq!(queue.recv(), Ok(first));
    assert_eq!(queue.len_bytes(), frame_len);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_millis(50)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "waiter resumed above the byte low-water mark"
    );

    assert_eq!(queue.recv(), Ok(second));
    assert!(
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("waiter resumed below low water")
    );
    assert!(handle.join().expect("join high-water waiter"));
}

#[test]
fn wait_until_below_high_water_blocks_until_byte_low_water() {
    let sample = json!({"n": 0});
    let frame_len = serialized_len(&sample);
    let limits = RpcLimits {
        inbound_high_water_frames: 64,
        inbound_low_water_frames: 32,
        inbound_high_water_bytes: frame_len * 2,
        inbound_low_water_bytes: frame_len,
        inbound_max_frames: 10,
        inbound_max_bytes: 100,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    let first = json!({"n": 1});
    let second = json!({"n": 2});
    assert_eq!(queue.try_push(first.clone()), Ok(()));
    assert_eq!(queue.try_push(second.clone()), Ok(()));

    let waiting_queue = Arc::clone(&queue);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let result = waiting_queue.wait_until_below_high_water();
        let _ = done_tx.send(result);
        result
    });
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the high-water mark"
    );

    let (popped_first_tx, popped_first_rx) = mpsc::channel();
    let (allow_second_tx, allow_second_rx) = mpsc::channel();
    let popper_queue = Arc::clone(&queue);
    let popper = thread::spawn(move || {
        assert_eq!(popper_queue.recv(), Ok(first));
        popped_first_tx.send(()).expect("signal first pop");
        allow_second_rx.recv().expect("wait for second pop permit");
        assert_eq!(popper_queue.recv(), Ok(second));
    });
    popped_first_rx.recv().expect("first frame popped");
    assert_eq!(
        done_rx.recv_timeout(Duration::from_millis(50)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "waiter resumed before low water"
    );
    allow_second_tx.send(()).expect("permit second pop");
    assert!(
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("waiter resumed below low water")
    );
    assert!(waiter.join().expect("join high-water waiter"));
    popper.join().expect("join popper");
}

#[test]
fn wait_until_below_high_water_returns_false_when_closed_or_failed() {
    let queue = BoundedEventQueue::new(&RpcLimits::default());
    queue.close();
    assert!(!queue.wait_until_below_high_water());

    let queue = BoundedEventQueue::new(&RpcLimits::default());
    queue.close_with_failure(RpcFailure::Disposed);
    assert!(!queue.wait_until_below_high_water());
}

#[test]
fn wait_until_below_high_water_unblocks_false_on_close_while_paused() {
    let limits = RpcLimits {
        inbound_high_water_frames: 1,
        inbound_low_water_frames: 1,
        inbound_high_water_bytes: 1000,
        inbound_low_water_bytes: 500,
        inbound_max_frames: 10,
        inbound_max_bytes: 1000,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    assert_eq!(queue.try_push(json!({"n": 1})), Ok(()));

    let waiting_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || waiting_queue.wait_until_below_high_water());
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the high-water mark"
    );
    queue.close();
    assert!(!handle.join().expect("join high-water waiter"));
    assert_eq!(queue.len_frames(), 1);
}

#[test]
fn wait_until_below_high_water_unblocks_false_on_failure_while_paused() {
    let limits = RpcLimits {
        inbound_high_water_frames: 1,
        inbound_low_water_frames: 1,
        inbound_high_water_bytes: 1000,
        inbound_low_water_bytes: 500,
        inbound_max_frames: 10,
        inbound_max_bytes: 1000,
        ..Default::default()
    };
    let queue = Arc::new(BoundedEventQueue::new(&limits));
    assert_eq!(queue.try_push(json!({"n": 1})), Ok(()));

    let waiting_queue = Arc::clone(&queue);
    let handle = thread::spawn(move || waiting_queue.wait_until_below_high_water());
    assert!(
        wait_until(Duration::from_secs(2), || queue.is_paused()),
        "waiter did not park at the high-water mark"
    );
    let failure = RpcFailure::Framing(tessik_agent::rpc::error::FramingFailure::MalformedJson);
    queue.close_with_failure(failure);
    assert!(!handle.join().expect("join high-water waiter"));
}
