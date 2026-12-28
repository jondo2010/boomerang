use crate::messages::{Frame, ObjectClass, Observation, Reply, Status};
use crate::policy::{Phase, Policy, BUDGET};
use boomerang::prelude::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Scripted runs use tag time. Interactive runs measure elapsed wall time.
#[derive(Clone, Copy)]
pub struct Clock(pub Option<Instant>);

impl Clock {
    pub fn now(self, tag: Tag) -> Duration {
        self.0.map_or_else(|| tag.offset(), |start| start.elapsed())
    }
}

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
    watchdog: Timer,
    #[mode(Phase::Idle)]
    idle: Timer,
    #[mode(Phase::Tracking)]
    tracking: Timer,
    #[mode(Phase::Degraded)]
    degraded: Timer,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            modes: Default::default(),
            select: Default::default(),
            watchdog: Timer::periodic(10_000_000),
            idle: Timer::periodic(500_000_000),
            tracking: Timer::periodic(33_333_334),
            degraded: Timer::periodic(200_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = TrackerPorts, resources = Events, config = Clock)]
pub struct Tracker {
    clock: Clock,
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
    // Reserve before emitting the request. A failed downstream transfer stops the run.
    fn submit(&mut self, mut request: Out<Frame>) -> ReactionResult {
        if self.outstanding.is_some() {
            return Ok(());
        }
        let Some(frame) = self.pending.take() else {
            return Ok(());
        };
        request.set(frame.clone())?;
        self.skipped += frame.id - self.last_id - 1;
        self.last_id = frame.id;
        self.outstanding = Some(frame);
        Ok(())
    }
}

#[reactions]
impl Tracker {
    #[init]
    fn new(clock: Clock) -> Self {
        Self {
            clock,
            last_capture: None,
            last_fresh: None,
            observation: None,
            policy: Policy::default(),
            pending: None,
            outstanding: None,
            skipped: 0,
            last_id: 0,
        }
    }

    #[reaction]
    fn capture(&mut self, #[trigger(frame)] frame: &Frame) {
        if self
            .last_capture
            .replace(frame.captured)
            .is_some_and(|previous| frame.captured - previous > BUDGET)
        {
            self.policy.capture_gap();
        }
        self.pending = Some(frame.clone());
    }

    #[mode(Phase::Idle)]
    #[reaction(idle)]
    fn sample_idle(&mut self, #[write(request)] request: Out<Frame>) -> ReactionResult {
        self.submit(request)
    }

    #[mode(Phase::Tracking)]
    #[reaction(tracking)]
    fn sample_tracking(&mut self, #[write(request)] request: Out<Frame>) -> ReactionResult {
        self.submit(request)
    }

    #[mode(Phase::Degraded)]
    #[reaction(degraded)]
    fn sample_degraded(&mut self, #[write(request)] request: Out<Frame>) -> ReactionResult {
        self.submit(request)
    }

    #[reaction(watchdog)]
    fn check(
        &mut self,
        tag: Tag,
        #[write(status)] mut status: Out<Status>,
        #[reset(Phase::Degraded)] degraded: Transition,
    ) -> ReactionResult {
        let now = self.clock.now(tag);
        if self.policy.mode != Phase::Degraded
            && self
                .outstanding
                .as_ref()
                .is_some_and(|job| now.saturating_sub(job.captured) > BUDGET)
        {
            self.policy.expire();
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
        let now = self.clock.now(tag);
        let latency = now.saturating_sub(frame.captured);
        let stale = latency > BUDGET;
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
