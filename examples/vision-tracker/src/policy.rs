use boomerang::prelude::{Mode, PortPayload, SchemaKey};
use std::time::Duration;

pub const BUDGET: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Tracking,
    Degraded,
}

impl PortPayload for Phase {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/phase/v1");
}

impl Mode for Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Tracking => "tracking",
            Self::Degraded => "degraded",
        }
    }
}

#[derive(Default)]
pub struct Policy {
    pub mode: Phase,
    absent_since: Option<Duration>,
    last_person: Option<Duration>,
    consecutive: u8,
}

impl Policy {
    pub fn visible(&self, now: Duration) -> bool {
        self.last_person
            .is_some_and(|t| now.saturating_sub(t) <= BUDGET)
    }

    pub fn capture_gap(&mut self) {
        self.absent_since = None;
    }

    pub fn expire(&mut self) {
        self.mode = Phase::Degraded;
        self.consecutive = 0;
        self.last_person = None;
        self.absent_since = None;
    }

    pub fn observe(&mut self, captured: Duration, now: Duration, person: bool) {
        if now.saturating_sub(captured) > BUDGET {
            self.expire();
            return;
        }

        self.last_person = person.then_some(captured);
        match self.mode {
            Phase::Degraded => {
                self.consecutive += 1;
                if self.consecutive == 3 {
                    self.mode = if person { Phase::Tracking } else { Phase::Idle };
                }
            }
            _ if person => {
                self.absent_since = None;
                self.mode = Phase::Tracking;
            }
            Phase::Tracking => {
                let start = *self.absent_since.get_or_insert(captured);
                if captured.saturating_sub(start) >= Duration::from_secs(1) {
                    self.mode = Phase::Idle;
                    self.absent_since = None;
                }
            }
            Phase::Idle => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_requires_three_consecutive_fresh_results() {
        for person in [true, false] {
            let mut policy = Policy::default();
            let now = Duration::from_secs(1);
            policy.observe(now - BUDGET, now, true);
            assert_eq!(policy.mode, Phase::Tracking);
            for _ in 0..2 {
                policy.observe(now - BUDGET - Duration::from_nanos(1), now, true);
                assert!(!policy.visible(now));
                for _ in 0..2 {
                    policy.observe(now, now, person);
                    assert_eq!(policy.mode, Phase::Degraded);
                }
            }
            policy.observe(now, now, person);
            assert_eq!(
                policy.mode,
                if person { Phase::Tracking } else { Phase::Idle }
            );
        }
    }

    #[test]
    fn missing_frames_do_not_confirm_absence() {
        let mut policy = Policy::default();
        let mut now = Duration::from_secs(1);
        policy.observe(now, now, true);
        now += Duration::from_millis(50);
        policy.observe(now, now, false);
        now += Duration::from_secs(2);
        policy.capture_gap();
        for _ in 0..20 {
            policy.observe(now, now, false);
            assert_eq!(policy.mode, Phase::Tracking);
            now += Duration::from_millis(50);
        }
        policy.observe(now, now, false);
        assert_eq!(policy.mode, Phase::Idle);
    }
}
