use super::*;
use crate::{
    error::ExecutionError,
    execution::application::Application,
    sched::{
        lifecycle::{IdlePolicy, StopRequest},
        machine::Terminal,
    },
    storage::{inline_table, InlineTable},
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::EnclaveId;
use core::time::Duration;

fn coordinator(idle: IdlePolicy) -> Coordinator<InlineTable<MemberIndex, MemberState, 2>> {
    let identities = [
        EnclaveId::new("deployment/a"),
        EnclaveId::new("deployment/b"),
    ];
    let mut identities = identities.into_iter();
    Coordinator::new(
        ExecutionEpoch(7),
        idle,
        inline_table(2, |_| MemberState::new(identities.next().unwrap())).unwrap(),
    )
    .unwrap()
}

#[test]
fn startup_requires_every_prepared_and_ready_member() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    let a = MemberIndex::new(0);
    let b = MemberIndex::new(1);
    control.prepared(a).unwrap();
    assert!(control.ready(a).is_err());
    control.prepared(b).unwrap();
    control.launch_complete().unwrap();
    control.ready(a).unwrap();
    assert!(!control.start_allowed());
    control.ready(b).unwrap();
    assert!(control.start_allowed());
    let revision = control.revision();
    control.ready(b).unwrap();
    assert_eq!(control.revision(), revision);
    control.terminal(b, Terminal::Aborted).unwrap();
    control.cleanup_complete(b).unwrap();
    control.exited(b).unwrap();
    let revision = control.revision();
    control.prepared(b).unwrap();
    control.ready(b).unwrap();
    control.launch_complete().unwrap();
    assert_eq!(control.revision(), revision);
    assert!(control.start_allowed());
}

#[test]
fn new_startup_reports_reject_retired_application_resources() {
    let member = MemberIndex::new(0);
    for report_ready in [false, true] {
        for retirement in 0..3 {
            let mut control = coordinator(IdlePolicy::KeepAlive);
            if report_ready {
                control.launch_complete().unwrap();
                control.prepared(member).unwrap();
                control.prepared(MemberIndex::new(1)).unwrap();
            }
            match retirement {
                0 => control.terminal(member, Terminal::Aborted).unwrap(),
                1 => control.cleanup_complete(member).unwrap(),
                _ => control.exited(member).unwrap(),
            }
            let revision = control.revision();
            let result = if report_ready {
                control.ready(member)
            } else {
                control.prepared(member)
            };
            assert_eq!(result, Err(ExecutionError::Invocation));
            assert_eq!(control.revision(), revision);
            assert!(!control.start_allowed());
        }
    }
}

#[test]
fn cleanup_without_verified_exit_keeps_completion_pending() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    control.launch_complete().unwrap();
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.prepared(member).unwrap();
    }
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.ready(member).unwrap();
        control.terminal(member, Terminal::Graceful).unwrap();
        control.cleanup_complete(member).unwrap();
    }
    assert_eq!(control.status(), DeploymentStatus::Pending);
    control.exited(MemberIndex::new(0)).unwrap();
    assert!(!control.all_retired());
    control.exited(MemberIndex::new(1)).unwrap();
    assert_eq!(control.status(), DeploymentStatus::Succeeded);
    assert!(control.all_retired());
    assert!(control
        .terminal(MemberIndex::new(1), Terminal::Aborted)
        .is_err());
}

#[test]
fn graceful_stop_uses_the_maximum_snapshot_and_applies_delay_once() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    control
        .stop(StopRequest::Graceful {
            delay: Duration::from_nanos(5),
        })
        .unwrap();
    control.snapshot(MemberIndex::new(0), Tag::ZERO).unwrap();
    let revision = control.revision();
    control.snapshot(MemberIndex::new(0), Tag::ZERO).unwrap();
    assert_eq!(control.revision(), revision);
    control
        .stop(StopRequest::Graceful {
            delay: Duration::from_nanos(3),
        })
        .unwrap();
    let base = Tag::ZERO.checked_delay(Duration::from_nanos(11)).unwrap();
    control.snapshot(MemberIndex::new(1), base).unwrap();
    let selected = Tag::new(Duration::from_nanos(14), 0);
    assert_eq!(
        control.instruction(MemberIndex::new(0)),
        StopControl::Selected {
            tag: selected,
            idle: false
        }
    );
    control
        .stop(StopRequest::Graceful {
            delay: Duration::from_secs(1),
        })
        .unwrap();
    assert_eq!(
        control.instruction(MemberIndex::new(1)),
        StopControl::Selected {
            tag: selected,
            idle: false
        }
    );
    control.stop(StopRequest::Abort).unwrap();
    assert_eq!(control.instruction(MemberIndex::new(0)), StopControl::Abort);
}

#[test]
fn idle_stop_rechecks_every_admission_revision_before_closure() {
    let mut control = coordinator(IdlePolicy::StopWhenIdle);
    let a = MemberIndex::new(0);
    let b = MemberIndex::new(1);
    control.idle(a, Some(3)).unwrap();
    let mut reads = 0;
    assert!(!control
        .try_idle_stop(|_| {
            reads += 1;
            (3, 0)
        })
        .unwrap());
    assert_eq!(reads, 0);
    control.idle(b, Some(8)).unwrap();
    assert!(!control
        .try_idle_stop(|key| if key == a { (4, 0) } else { (8, 0) })
        .unwrap());
    assert!(!control.external_closed());
    control.withdraw_idle(a).unwrap();
    control.idle(a, Some(4)).unwrap();
    assert!(control
        .try_idle_stop(|key| if key == a { (4, 0) } else { (8, 0) })
        .unwrap());
    assert!(control.external_closed());
}

#[test]
fn first_failure_survives_cleanup_and_verified_retirement() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    let first = FailureRecord {
        member: Some(MemberIndex::new(0)),
        operation: ExecutionPhase::Callback,
        error: ExecutionError::Effect,
    };
    assert!(control.fail(first));
    assert!(!control.fail(FailureRecord {
        error: ExecutionError::Platform,
        ..first
    }));
    assert_eq!(control.status(), DeploymentStatus::Failed(first));
    assert!(control.external_closed());
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.exited(member).unwrap();
    }
    assert!(control.all_retired());
    assert_eq!(control.status(), DeploymentStatus::Failed(first));
}

#[test]
fn released_startup_survives_a_later_callback_failure() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    control.launch_complete().unwrap();
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.prepared(member).unwrap();
    }
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.ready(member).unwrap();
    }
    control.fail(FailureRecord {
        member: Some(MemberIndex::new(0)),
        operation: ExecutionPhase::Callback,
        error: ExecutionError::Invocation,
    });
    assert!(control.start_allowed());
    assert_eq!(control.instruction(MemberIndex::new(1)), StopControl::Abort);
}

#[test]
fn failure_before_readiness_prevents_startup_release() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    control.launch_complete().unwrap();
    for member in [MemberIndex::new(0), MemberIndex::new(1)] {
        control.prepared(member).unwrap();
    }
    control.ready(MemberIndex::new(0)).unwrap();
    control.fail(FailureRecord {
        member: Some(MemberIndex::new(0)),
        operation: ExecutionPhase::Factory,
        error: ExecutionError::Invocation,
    });
    control.ready(MemberIndex::new(1)).unwrap();
    assert!(!control.start_allowed());
}

use crate::execution::{
    application::{ApplicationDefinition, DefinedResources},
    driver::{Bindings, DriverStep, NoClock},
    failure::{DeterministicSignal, FailureSignal, WaitRegistration},
    ingress::{IngressBacking, IngressBinding},
    invocation::{CallbackOutcome, Command},
    setup::BindingRegistry,
};
use crate::{
    sched::{effects::EffectPolicy, lifecycle::DriverRelease, machine::Machine},
    storage::{
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        PayloadHandle,
    },
    test_support::images,
};
use boomerang_runtime_types::image::{
    ActionIndex, BindingKind, BindingSlotIndex, LocalScheduleView, ReactionIndex,
};
use core::cell::{Cell, RefCell};

struct Definition;
impl BindingRegistry for Definition {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::NativeBindings.kind(slot)
    }
}
impl ApplicationDefinition for Definition {
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = IngressBacking<'static, u32, 2, 1>;
    type Bindings = Body;
    const ALLOW_EXECUTE_LATE: bool = false;
    fn schedule() -> LocalScheduleView<'static> {
        images::native()
    }
    fn storage() -> Result<Self::Storage, ExecutionError> {
        InlineSchedulerStorage::new(&Self::schedule())
    }
    fn admission(
        image: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError> {
        IngressBacking::new(image, epoch)
    }
}
struct Body;
impl Bindings<()> for Body {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: crate::execution::driver::CallbackAccess<'_, ()>,
        _: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        CallbackOutcome::unit()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut []
    }
    fn release(&mut self, _: PayloadHandle) {
        panic!("no fixture payloads");
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}
impl IngressBinding<u32> for Body {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        Err((ExecutionError::Invocation, value))
    }
}
struct Access {
    control: RefCell<Coordinator<InlineTable<MemberIndex, MemberState, 2>>>,
    calls: Cell<usize>,
    signal: DeterministicSignal,
}
impl CoordinationAccess for &Access {
    fn revision(&self) -> u64 {
        self.control.borrow().revision()
    }
    fn coordinate(
        &self,
        member: MemberIndex,
        command: CoordinationCommand,
    ) -> Result<CoordinationView, ExecutionError> {
        self.with(|control| control.coordinate(member, command))
    }
}
impl Access {
    fn with<R>(
        &self,
        operation: impl FnOnce(&mut Coordinator<InlineTable<MemberIndex, MemberState, 2>>) -> R,
    ) -> R {
        self.calls.set(self.calls.get() + 1);
        let previous = self.control.borrow().revision();
        let result = operation(&mut self.control.borrow_mut());
        if self.control.borrow().revision() != previous {
            self.signal.publish();
        }
        result
    }
}

fn access() -> Access {
    Access {
        control: RefCell::new(
            Coordinator::new(
                images::profile().epoch,
                IdlePolicy::KeepAlive,
                inline_table(1, |_| {
                    MemberState::new(Definition::schedule().enclave().enclave_id())
                })
                .unwrap(),
            )
            .unwrap(),
        ),
        calls: Cell::new(0),
        signal: DeterministicSignal::default(),
    }
}

#[test]
fn unchanged_participant_turns_do_not_acquire_coordinator_access() {
    let access = access();
    let member = MemberIndex::new(0);
    access.with(|control| {
        control.prepared(member).unwrap();
        control.launch_complete().unwrap();
        control.ready(member).unwrap();
    });
    let application = DefinedResources::<Definition>::prepare(images::profile())
        .unwrap()
        .initialize(NoClock, DeterministicSignal::default(), |_| Ok(Body))
        .unwrap();
    let mut participant = Participant::new(application, member, &access).unwrap();
    for _ in 0..100 {
        participant.step().unwrap();
    }
    let calls = access.calls.get();
    let mut pending = 0;
    for _ in 0..20 {
        pending += usize::from(matches!(
            participant.step().unwrap(),
            DriverStep::Pending { .. }
        ));
    }
    assert!(pending > 0);
    assert_eq!(access.calls.get(), calls);
}

#[test]
fn snapshot_collection_preserves_driver_waits_until_peer_report() {
    let access = access();
    let member = MemberIndex::new(0);
    let peer = MemberIndex::new(1);
    *access.control.borrow_mut() = Coordinator::new(
        images::profile().epoch,
        IdlePolicy::KeepAlive,
        inline_table(2, |key| {
            MemberState::new(if key == member {
                Definition::schedule().enclave().enclave_id()
            } else {
                EnclaveId::new("deployment/peer")
            })
        })
        .unwrap(),
    )
    .unwrap();
    access.with(|control| {
        control.prepared(member).unwrap();
        control.prepared(peer).unwrap();
        control.launch_complete().unwrap();
        control.ready(member).unwrap();
        control.ready(peer).unwrap();
    });
    let application = DefinedResources::<Definition>::prepare(images::profile())
        .unwrap()
        .initialize(NoClock, DeterministicSignal::default(), |_| Ok(Body))
        .unwrap();
    let mut participant = Participant::new(application, member, &access).unwrap();
    let wait = (0..100)
        .find_map(|_| match participant.step().unwrap() {
            DriverStep::Pending { wait, .. } => Some(wait),
            _ => None,
        })
        .expect("driver wait");
    access.with(|control| {
        control
            .stop(StopRequest::Graceful {
                delay: Duration::ZERO,
            })
            .unwrap();
    });
    for _ in 0..3 {
        let DriverStep::Pending { wait: retained, .. } = participant.step().unwrap() else {
            panic!("snapshot collection must pause the driver");
        };
        assert_eq!(retained.routes, wait.routes);
        assert_eq!(retained.input, wait.input);
        assert_eq!(retained.physical_release, wait.physical_release);
        assert_eq!(retained.capacity, wait.capacity);
        assert_eq!(retained.active_invocation, wait.active_invocation);
        assert_eq!(retained.effects, wait.effects);
        assert_eq!(retained.lifecycle, wait.lifecycle);
    }
    let revision = (&access).revision();
    participant.step().unwrap();
    assert_eq!((&access).revision(), revision);
    access.with(|control| control.snapshot(peer, Tag::ZERO).unwrap());
    let terminal = (0..100)
        .find_map(|_| match participant.step().unwrap() {
            DriverStep::Terminal(terminal) => Some(terminal),
            _ => None,
        })
        .expect("common stop completes");
    assert_eq!(terminal, Terminal::Graceful);
}

#[test]
fn participant_rejects_another_epoch_or_member_identity() {
    for epoch_mismatch in [false, true] {
        let access = access();
        access.control.borrow_mut().epoch = if epoch_mismatch {
            ExecutionEpoch(u64::MAX)
        } else {
            images::profile().epoch
        };
        let application = DefinedResources::<Definition>::prepare(images::profile())
            .unwrap()
            .initialize(NoClock, DeterministicSignal::default(), |_| Ok(Body))
            .unwrap();
        let member = MemberIndex::new(if epoch_mismatch { 0 } else { 1 });
        assert!(matches!(
            Participant::new(application, member, &access),
            Err(ExecutionError::StaleIdentity)
        ));
    }
}

#[test]
fn duplicate_membership_is_rejected() {
    let members =
        inline_table::<MemberIndex, _, 2>(2, |_| MemberState::new(EnclaveId::new("same"))).unwrap();
    assert!(matches!(
        Coordinator::new(ExecutionEpoch(7), IdlePolicy::KeepAlive, members),
        Err(ExecutionError::StaleIdentity)
    ));
}

#[test]
fn exhausted_revision_never_wraps_and_still_retains_failure() {
    let mut control = coordinator(IdlePolicy::KeepAlive);
    control.revision = u64::MAX;
    assert_eq!(
        control.prepared(MemberIndex::new(0)),
        Err(ExecutionError::GenerationExhausted)
    );
    let failure = FailureRecord {
        member: None,
        operation: ExecutionPhase::Running,
        error: ExecutionError::GenerationExhausted,
    };
    assert!(control.fail(failure));
    assert_eq!(control.revision(), u64::MAX);
    assert_eq!(control.status(), DeploymentStatus::Failed(failure));
}

#[test]
fn participant_imports_the_deployment_failure_before_local_abort() {
    let access = access();
    let application = DefinedResources::<Definition>::prepare(images::profile())
        .unwrap()
        .initialize(NoClock, DeterministicSignal::default(), |_| Ok(Body))
        .unwrap();
    let mut participant = Participant::new(application, MemberIndex::new(0), &access).unwrap();
    access.control.borrow_mut().fail(FailureRecord {
        member: None,
        operation: ExecutionPhase::Preflight,
        error: ExecutionError::Effect,
    });
    let mut terminal = None;
    for _ in 0..100 {
        if let DriverStep::Terminal(result) = participant.step().unwrap() {
            terminal = Some(result);
            break;
        }
    }
    assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Effect)));
}

#[test]
fn participant_registers_after_idle_publication_wakes_the_application() {
    let access = access();
    let member = MemberIndex::new(0);
    access.control.borrow_mut().idle_policy = IdlePolicy::StopWhenIdle;
    access.with(|control| {
        control.prepared(member).unwrap();
        control.launch_complete().unwrap();
        control.ready(member).unwrap();
    });
    let application = DefinedResources::<Definition>::prepare(images::profile())
        .unwrap()
        .initialize(NoClock, &access.signal, |_| Ok(Body))
        .unwrap();
    let mut participant = Participant::new(application, member, &access).unwrap();
    for _ in 0..1000 {
        let previous = (&access).revision();
        if let DriverStep::Pending { registration, .. } = participant.step().unwrap() {
            if (&access).revision() != previous {
                assert_eq!(registration, WaitRegistration::Ready);
                return;
            }
        }
    }
    panic!("idle evidence never published");
}
