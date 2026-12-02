//! Pause/cancel switch shared between a worker thread and the UI commands.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

#[derive(Default)]
pub struct Control {
    cancelled: AtomicBool,
    paused: AtomicBool,
}

impl Control {
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Relaxed);
    }

    /// Called by the worker between chunks: waits while paused, false once cancelled.
    pub fn proceed(&self) -> bool {
        while self.paused.load(Relaxed) && !self.cancelled.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
        !self.cancelled.load(Relaxed)
    }
}
