use crate::messages::{
    Command, Frame, ObjectClass, Observation, Reply, ReplyDecision, Status, WatchdogDecision,
};
use crate::policy::{Phase, Policy};
use crate::scenario::ScenarioConfig;
use boomerang::prelude::*;
use std::sync::Arc;
use std::time::Duration;

#[derive(Default, Interface)]
pub struct TrackerPorts {
    pub command: Input<Command>,
    pub frame: Input<Frame>,
    pub request: Output<Frame>,
    pub reply: Input<Reply>,
    pub status: Output<Status>,
    pub watchdog_decision: Output<WatchdogDecision>,
    pub reply_decision: Output<ReplyDecision>,
}

#[derive(Resources)]
pub struct Events {
    modes: Modes<Phase>,
    select: Logical<Phase>,
    #[default(Timer::every(Duration::from_millis(10)))]
    watchdog: Timer,
    #[mode(Phase::Idle)]
    #[default(Timer::every(Duration::from_millis(500)))]
    idle: Timer,
    #[mode(Phase::Tracking)]
    #[default(Timer::every(Duration::from_nanos(33_333_334)))]
    tracking: Timer,
    #[mode(Phase::Degraded)]
    #[default(Timer::every(Duration::from_millis(200)))]
    degraded: Timer,
}

/// Totals at the actual decisions, before watchdog sampling and display filtering.
#[derive(Default, Clone, Copy)]
pub struct Totals {
    pub requests: u64,
    pub replies: u64,
    pub stale: u64,
    pub age_ns: u128,
    pub max_age: Duration,
    pub transitions: u64,
}

#[derive(Reactor)]
#[reactor(interface = TrackerPorts, resources = Events, config = ScenarioConfig)]
pub struct Tracker {
    pub totals: Totals,
    quit: Option<Tag>,
    last_capture: Option<Duration>,
    last_fresh: Option<Duration>,
    observation: Option<Arc<Observation>>,
    policy: Policy,
    pending: Option<Frame>,
    outstanding: Option<Frame>,
    skipped: u64,
    last_id: u64,
}

impl Tracker {
    pub(crate) fn report(&self) {
        let Some(quit) = self.quit else { return };
        let totals = self.totals;
        let seconds = quit.offset().as_secs_f64();
        let rate = if seconds == 0.0 {
            0.0
        } else {
            totals.replies as f64 / seconds
        };
        println!("Through Quit: requests={} completed={} stale={} outstanding at Quit={} mode transitions={}",
            totals.requests, totals.replies, totals.stale, totals.requests - totals.replies, totals.transitions);
        println!("Completed replies per elapsed second through Quit: {rate:.2}");
        if totals.replies == 0 {
            println!("Capture-to-reply age: mean=n/a max=n/a");
        } else {
            println!(
                "Capture-to-reply age: mean={:.3} ms max={:.3} ms",
                totals.age_ns as f64 / totals.replies as f64 / 1e6,
                totals.max_age.as_secs_f64() * 1e3
            );
        }
    }

    fn reporting(&self, tag: Tag) -> bool {
        self.quit.is_none_or(|end| tag <= end)
    }

    fn record_reply(&mut self, tag: Tag, latency: Duration, stale: bool) {
        if self.reporting(tag) {
            self.totals.replies += 1;
            self.totals.stale += u64::from(stale);
            self.totals.age_ns += latency.as_nanos();
            self.totals.max_age = self.totals.max_age.max(latency);
        }
    }

    // Reserve before emitting the request. A failed downstream transfer stops the run.
    fn submit(&mut self, tag: Tag, mut request: Out<Frame>) -> ReactionResult {
        if self.outstanding.is_some() {
            return Ok(());
        }
        let Some(frame) = self.pending.take() else {
            return Ok(());
        };
        request.set(frame.clone())?;
        if self.reporting(tag) {
            self.totals.requests += 1;
        }
        self.skipped += frame.id - self.last_id - 1;
        self.last_id = frame.id;
        self.outstanding = Some(frame);
        Ok(())
    }
}

#[reactions]
impl Tracker {
    #[init]
    fn new(config: ScenarioConfig) -> Self {
        Self {
            quit: None,
            totals: Totals::default(),
            last_capture: None,
            last_fresh: None,
            observation: None,
            policy: Policy::new(config.freshness_budget, config.initial_mode),
            pending: None,
            outstanding: None,
            skipped: 0,
            last_id: 0,
        }
    }

    #[reaction]
    fn command(&mut self, tag: Tag, #[trigger(command)] command: &Command) {
        if *command == Command::Quit {
            self.quit.get_or_insert(tag);
        }
    }

    #[reaction]
    fn capture(&mut self, #[trigger(frame)] frame: &Frame) {
        if self
            .last_capture
            .replace(frame.captured)
            .is_some_and(|previous| frame.captured - previous > self.policy.budget)
        {
            self.policy.capture_gap();
        }
        self.pending = Some(frame.clone());
    }

    #[mode(Phase::Idle)]
    #[reaction(idle)]
    fn sample_idle(&mut self, tag: Tag, #[write(request)] request: Out<Frame>) -> ReactionResult {
        self.submit(tag, request)
    }

    #[mode(Phase::Tracking)]
    #[reaction(tracking)]
    fn sample_tracking(
        &mut self,
        tag: Tag,
        #[write(request)] request: Out<Frame>,
    ) -> ReactionResult {
        self.submit(tag, request)
    }

    #[mode(Phase::Degraded)]
    #[reaction(degraded)]
    fn sample_degraded(
        &mut self,
        tag: Tag,
        #[write(request)] request: Out<Frame>,
    ) -> ReactionResult {
        self.submit(tag, request)
    }

    #[reaction(watchdog)]
    fn check(
        &mut self,
        tag: Tag,
        #[write(status)] mut status: Out<Status>,
        #[write(watchdog_decision)] mut watchdog_decision: Out<WatchdogDecision>,
        #[reset(Phase::Degraded)] degraded: Transition,
    ) -> ReactionResult {
        let now = tag.offset();
        if self.policy.mode != Phase::Degraded
            && self
                .outstanding
                .as_ref()
                .is_some_and(|job| now.saturating_sub(job.captured) > self.policy.budget)
        {
            watchdog_decision.set(WatchdogDecision {
                previous: self.policy.mode,
                id: self.outstanding.as_ref().unwrap().id,
            })?;
            self.policy.expire();
            if self.reporting(tag) {
                self.totals.transitions += 1;
            }
            degraded.request()?;
        }
        status.set(Status {
            observation: self.observation.clone(),
            fresh_age: self.last_fresh.map(|at| now.saturating_sub(at)),
            submitted: self.last_id,
            mode: self.policy.mode,
            visible: self.policy.visible(now),
            busy: self.outstanding.is_some(),
            skipped: self.skipped,
        })
    }

    #[reaction]
    fn complete(
        &mut self,
        #[trigger(reply)] result: &Reply,
        tag: Tag,
        #[write(reply_decision)] mut reply_decision: Out<ReplyDecision>,
        #[schedule(select)] mut select: Schedule<Phase>,
    ) -> ReactionResult {
        let frame = self
            .outstanding
            .take()
            .ok_or("unexpected inference reply")?;
        if frame.id != result.id {
            return Err("inference reply does not match the outstanding frame");
        }
        let previous = self.policy.mode;
        let crate::messages::DetectorResult::Detections(detections) = &result.detections else {
            return Err("inference worker failed");
        };
        let now = tag.offset();
        let latency = now.saturating_sub(frame.captured);
        let stale = latency > self.policy.budget;
        self.record_reply(tag, latency, stale);
        if !stale {
            self.last_fresh = Some(frame.captured);
        }
        let person = detections.iter().any(|d| d.class == ObjectClass::Person);
        self.policy.observe(frame.captured, now, person);
        reply_decision.set(ReplyDecision {
            id: frame.id,
            stale,
            previous,
            selected: self.policy.mode,
        })?;
        self.observation = Some(Arc::new(Observation {
            frame,
            latency,
            stale,
            detections: if stale {
                Vec::new()
            } else {
                detections.clone()
            },
        }));
        if previous != self.policy.mode {
            if self.reporting(tag) {
                self.totals.transitions += 1;
            }
            select.now(self.policy.mode)?;
        }
        Ok(())
    }

    #[reaction]
    fn to_idle(
        &self,
        #[trigger(select)] phase: &Phase,
        #[reset(Phase::Idle)] next: Transition,
    ) -> ReactionResult {
        if *phase == Phase::Idle {
            next.request()?;
        }
        Ok(())
    }

    #[reaction]
    fn to_tracking(
        &self,
        #[trigger(select)] phase: &Phase,
        #[reset(Phase::Tracking)] next: Transition,
    ) -> ReactionResult {
        if *phase == Phase::Tracking {
            next.request()?;
        }
        Ok(())
    }

    #[reaction]
    fn to_degraded(
        &self,
        #[trigger(select)] phase: &Phase,
        #[reset(Phase::Degraded)] next: Transition,
    ) -> ReactionResult {
        if *phase == Phase::Degraded {
            next.request()?;
        }
        Ok(())
    }
}

#[test]
fn quit_includes_decisions_at_the_same_tag_only() {
    let mut tracker = Tracker::new(ScenarioConfig::interactive(None));
    let quit = Tag::new(Duration::from_millis(20), 2);
    let latency = Duration::from_millis(5);
    tracker.command(quit, &Command::Quit);
    tracker.record_reply(quit, latency, false);
    tracker.record_reply(Tag::new(quit.offset(), 3), latency * 2, true);
    assert_eq!(tracker.totals.replies, 1);
    assert_eq!(tracker.totals.stale, 0);
    assert_eq!(tracker.totals.max_age, latency);
}
