//! Thread-safe [`EventSink`] recorder for tests.

use std::sync::{Arc, Mutex};

use crate::traits::{CoreEvent, EventSink};

/// Thread-safe event recorder implementing [`EventSink`].
#[derive(Debug, Default, Clone)]
pub struct RecordingEventSink {
    events: Arc<Mutex<Vec<CoreEvent>>>,
}

impl RecordingEventSink {
    /// Creates an empty recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cloned snapshot of all recorded events.
    #[must_use]
    pub fn events(&self) -> Vec<CoreEvent> {
        let guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone()
    }

    /// Clears recorded events.
    pub fn clear(&self) {
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
    }
}

impl EventSink for RecordingEventSink {
    fn emit(&self, event: CoreEvent) {
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(event);
    }
}
