//! Throttled IPC: per-channel minimum interval, latest payload wins (coalescing).
//!
//! Workers can produce thousands of progress events per second; the WebView only needs ~20 Hz.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default minimum gap between two emits on one channel (20 Hz).
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(50);

/// Coalescing throttle keyed by channel name.
#[derive(Default)]
pub struct Throttle {
    last: Mutex<HashMap<String, Instant>>,
}

impl Throttle {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when `channel` may emit now (and records the emit); false means "drop, a newer one follows".
    pub fn allow(&self, channel: &str, interval: Duration) -> bool {
        let now = Instant::now();
        let mut map = self.last.lock().expect("throttle lock");
        match map.get(channel) {
            Some(prev) if now.duration_since(*prev) < interval => false,
            _ => {
                map.insert(channel.to_string(), now);
                true
            }
        }
    }

    /// Force the next `allow` to pass (use for final / terminal events such as "done").
    pub fn reset(&self, channel: &str) {
        self.last.lock().expect("throttle lock").remove(channel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_bursts_but_passes_first_and_after_reset() {
        let th = Throttle::new();
        let iv = Duration::from_secs(60);
        assert!(th.allow("render-state", iv));
        assert!(!th.allow("render-state", iv));
        assert!(th.allow("worker-logs", iv), "channels are independent");
        th.reset("render-state");
        assert!(th.allow("render-state", iv));
    }

    #[test]
    fn passes_again_after_interval() {
        let th = Throttle::new();
        let iv = Duration::from_millis(5);
        assert!(th.allow("c", iv));
        std::thread::sleep(Duration::from_millis(15));
        assert!(th.allow("c", iv));
    }
}
