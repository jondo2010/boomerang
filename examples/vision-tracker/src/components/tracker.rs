use crate::messages::{Frame, ObjectClass, Observation, Reply, Status};
use crate::policy::{Phase, Policy};
use crate::scenario::ScenarioConfig;
use boomerang::prelude::*;
use std::sync::Arc;
use std::time::Duration;

#[derive(Default, Interface)]
pub struct TrackerPorts {
    pub frame: Input<Frame>,
    pub request: Output<Frame>,
    pub reply: Input<Reply>,
    pub status: Output<Status>,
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
#[reactor(interface = TrackerPorts, resources = Events, config = (ScenarioConfig, Option<Tag>))]
pub struct Tracker {
    // Count every delivered input, even if native shutdown drains work after Quit.
    pub frames: u64,
    pub totals: Totals,
    report_until: Option<Tag>,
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
    fn reporting(&self, tag: Tag) -> bool {
        self.report_until.is_some_and(|end| tag <= end)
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
    fn new((config, report_until): (ScenarioConfig, Option<Tag>)) -> Self {
        Self {
            report_until,
            frames: 0,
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
    fn capture(&mut self, #[trigger(frame)] frame: &Frame) {
        self.frames += 1;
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
        #[reset(Phase::Degraded)] degraded: Transition,
    ) -> ReactionResult {
        let now = tag.offset();
        if self.policy.mode != Phase::Degraded
            && self
                .outstanding
                .as_ref()
                .is_some_and(|job| now.saturating_sub(job.captured) > self.policy.budget)
        {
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
        let detections = result
            .detections
            .as_ref()
            .map_err(|_| "inference worker failed")?;
        let now = tag.offset();
        let latency = now.saturating_sub(frame.captured);
        let stale = latency > self.policy.budget;
        if self.reporting(tag) {
            self.totals.replies += 1;
            self.totals.stale += u64::from(stale);
            self.totals.age_ns += latency.as_nanos();
            self.totals.max_age = self.totals.max_age.max(latency);
        }
        if !stale {
            self.last_fresh = Some(frame.captured);
        }
        let person = detections.iter().any(|d| d.class == ObjectClass::Person);
        self.policy.observe(frame.captured, now, person);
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
