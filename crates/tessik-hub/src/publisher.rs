//! Post-commit event publication seam for the Hub server.
//!
//! The publisher fans committed durable events out to in-process subscribers.
//! Publishing is best-effort: an event with no current receivers is ignored.

use tessik_contract::Event;
use tokio::sync::broadcast;

/// Broadcasts committed events to in-process subscribers.
#[derive(Clone)]
pub struct EventPublisher {
    sender: broadcast::Sender<Event>,
}

impl EventPublisher {
    /// Creates a publisher with the given broadcast channel capacity.
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        Self { sender }
    }

    /// Creates a receiver subscribed to future published events.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.sender.subscribe()
    }

    /// Publishes a committed event, ignoring the absence of receivers.
    pub fn publish(&self, event: Event) {
        let _ = self.sender.send(event);
    }
}
