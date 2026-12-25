//! Delays between automatic reconnects. Callers stop as soon as an error is not
//! [`super::SshError::retryable`].
use std::time::Duration;

const TERMINAL: &[u64] = &[1, 2, 5, 10, 20, 30];
const TUNNEL: &[u64] = &[1, 2, 4, 8, 15, 30];
/// A connection that lasted this long was not part of the same outage.
const STABLE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(crate) struct Backoff {
    steps: &'static [u64],
    forever: bool,
    attempt: usize,
}
impl Backoff {
    /// Six attempts, then the session is lost until the user asks for it.
    pub(crate) fn terminal() -> Self {
        Self {
            steps: TERMINAL,
            forever: false,
            attempt: 0,
        }
    }
    /// Until stopped, with jitter so that several tunnels do not retry at once.
    pub(crate) fn tunnel() -> Self {
        Self {
            steps: TUNNEL,
            forever: true,
            attempt: 0,
        }
    }
    /// Attempts made since the last stable connection.
    pub(crate) fn attempt(&self) -> u32 {
        self.attempt.try_into().unwrap_or(u32::MAX)
    }
    /// Report how long the connection that just ended had lasted.
    pub(crate) fn lasted(&mut self, connected: Duration) {
        if connected >= STABLE {
            self.attempt = 0;
        }
    }
    pub(crate) fn next(&mut self) -> Option<Duration> {
        let last = self.steps.len() - 1;
        if self.attempt > last && !self.forever {
            return None;
        }
        let delay = Duration::from_secs(self.steps[self.attempt.min(last)]);
        self.attempt = self.attempt.saturating_add(1);
        if !self.forever {
            return Some(delay);
        }
        let mut byte = [128];
        let _ = getrandom::fill(&mut byte);
        // 0.8 to 1.2
        Some(delay.mul_f64(0.8 + 0.4 * f64::from(byte[0]) / 255.0))
    }
}
