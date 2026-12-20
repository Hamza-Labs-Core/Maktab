//! RFC 8628 client pacing for the desktop device-code fallback.
//!
//! The installation never polls faster than the region asks: `slow_down` adds five
//! seconds, transport failures double the wait (bounded), and polling stops for good on
//! approval, denial, cancellation or expiry.

use maktab_protocol::native::{
    PollState, DEVICE_MAX_LIFETIME_SECS, DEVICE_MAX_POLL_INTERVAL_SECS,
    DEVICE_POLL_DEFAULT_INTERVAL_SECS, DEVICE_SLOW_DOWN_INCREMENT_SECS,
};

/// What the client observed on its last poll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollObservation {
    State(PollState),
    /// No answer (network failure, 5xx): unknown, so back off.
    TransportFailure,
}

/// Next step for the polling loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollStep {
    /// Wait this many seconds, then poll again.
    WaitSecs(u64),
    /// Stop polling with this terminal state.
    Stop(PollState),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PollPlan {
    interval: u64,
    backoff: u64,
    expires_at: u64,
}

impl PollPlan {
    /// `interval` and `expires_in` as returned by `/auth/native/device_authorization`.
    pub fn new(interval: u64, expires_in: u64, now: u64) -> Self {
        let interval = if interval == 0 {
            DEVICE_POLL_DEFAULT_INTERVAL_SECS
        } else {
            interval.min(DEVICE_MAX_POLL_INTERVAL_SECS)
        };
        Self {
            interval,
            backoff: interval,
            expires_at: now.saturating_add(expires_in.min(DEVICE_MAX_LIFETIME_SECS)),
        }
    }

    pub fn interval(&self) -> u64 {
        self.interval
    }

    /// First wait before the first poll.
    pub fn first(&self, now: u64) -> PollStep {
        self.bounded(self.interval, now)
    }

    pub fn next(&mut self, observation: PollObservation, now: u64) -> PollStep {
        match observation {
            PollObservation::State(PollState::Pending) => {
                self.backoff = self.interval;
                self.bounded(self.interval, now)
            }
            PollObservation::State(PollState::SlowDown) => {
                self.interval = (self.interval + DEVICE_SLOW_DOWN_INCREMENT_SECS)
                    .min(DEVICE_MAX_POLL_INTERVAL_SECS);
                self.backoff = self.interval;
                self.bounded(self.interval, now)
            }
            PollObservation::TransportFailure => {
                self.backoff = (self.backoff * 2).min(DEVICE_MAX_POLL_INTERVAL_SECS);
                self.bounded(self.backoff, now)
            }
            PollObservation::State(state) => PollStep::Stop(state),
        }
    }

    fn bounded(&self, wait: u64, now: u64) -> PollStep {
        if now.saturating_add(wait) >= self.expires_at {
            PollStep::Stop(PollState::Expired)
        } else {
            PollStep::WaitSecs(wait)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_follows_the_region() {
        let mut plan = PollPlan::new(5, 600, 0);
        assert_eq!(plan.first(0), PollStep::WaitSecs(5));
        assert_eq!(
            plan.next(PollObservation::State(PollState::Pending), 5),
            PollStep::WaitSecs(5)
        );
        assert_eq!(
            plan.next(PollObservation::State(PollState::SlowDown), 10),
            PollStep::WaitSecs(10)
        );
        assert_eq!(
            plan.next(PollObservation::TransportFailure, 20),
            PollStep::WaitSecs(20)
        );
        assert_eq!(
            plan.next(PollObservation::TransportFailure, 40),
            PollStep::WaitSecs(40)
        );
        assert_eq!(
            plan.next(PollObservation::State(PollState::Pending), 80),
            PollStep::WaitSecs(10)
        );
        for state in [PollState::Approved, PollState::Denied, PollState::Expired] {
            assert_eq!(
                plan.next(PollObservation::State(state), 90),
                PollStep::Stop(state)
            );
        }
    }

    #[test]
    fn bounded_by_expiry_and_caps() {
        let mut plan = PollPlan::new(0, 12, 0);
        assert_eq!(plan.interval(), DEVICE_POLL_DEFAULT_INTERVAL_SECS);
        assert_eq!(
            plan.next(PollObservation::State(PollState::SlowDown), 5),
            PollStep::Stop(PollState::Expired)
        );
        let mut plan = PollPlan::new(10_000, 100_000, 0);
        assert_eq!(plan.interval(), DEVICE_MAX_POLL_INTERVAL_SECS);
        for _ in 0..10 {
            assert_eq!(
                plan.next(PollObservation::TransportFailure, 0),
                PollStep::WaitSecs(DEVICE_MAX_POLL_INTERVAL_SECS)
            );
        }
        assert_eq!(
            PollPlan::new(5, 100_000, 0).next(
                PollObservation::State(PollState::Pending),
                DEVICE_MAX_LIFETIME_SECS
            ),
            PollStep::Stop(PollState::Expired)
        );
    }
}
