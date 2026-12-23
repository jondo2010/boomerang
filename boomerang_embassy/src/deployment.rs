//! Coordinated execution of prepared Enclaves on Embassy executors.

use crate::{EmbassyClock, EmbassySignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{ApplicationDefinition, DefinedResources, InitializationContext},
        deployment::{
            CoordinationAccess, CoordinationCommand, CoordinationView, Coordinator,
            DeploymentStatus, ExecutionPhase, FailureRecord, MemberIndex, MemberState, Participant,
        },
        driver::Bindings,
        failure::FailureSignal,
        ingress::{IngressBinding, IngressGate},
    },
    sched::{lifecycle::IdlePolicy, machine::Terminal},
    storage::{inline_table, InlineTable},
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::EnclaveId;
use core::cell::RefCell;
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use embassy_time::Instant;
use tinymap::Key;

/// Fixed coordinator storage indexed by the deployment member.
type Members<const N: usize> = Coordinator<InlineTable<MemberIndex, MemberState, N>>;

/// Shared startup, stop, and completion control for prepared Embassy Enclaves.
///
/// Board code supplies a multicore critical-section implementation when members
/// run on different cores. The coordinator never invokes a reactor under its lock.
pub struct EmbassyDeployment<const N: usize> {
    /// Portable lifecycle state under the Embassy critical section.
    coordinator: Mutex<CriticalSectionRawMutex, RefCell<Members<N>>>,
    /// Independent wake and failure evidence for each member.
    signals: [EmbassySignal; N],
    /// Common epoch of all prepared Enclaves.
    epoch: ExecutionEpoch,
}

impl<const N: usize> EmbassyDeployment<N> {
    /// Fixes membership before the platform launches any member.
    pub fn new(
        epoch: ExecutionEpoch,
        enclaves: [EnclaveId<'static>; N],
    ) -> Result<Self, ExecutionError> {
        let mut enclaves = enclaves.into_iter();
        let members = inline_table(N, |_| {
            MemberState::new(enclaves.next().expect("fixed roster"))
        })?;
        Ok(Self {
            coordinator: Mutex::new(RefCell::new(Coordinator::new(
                epoch,
                IdlePolicy::KeepAlive,
                members,
            )?)),
            signals: core::array::from_fn(|_| EmbassySignal::new()),
            epoch,
        })
    }

    /// Confirms that all members have prepared their execution and binding resources.
    pub fn prepared(&self) -> Result<(), ExecutionError> {
        self.mutate(|members| {
            for index in 0..N {
                members.prepared(MemberIndex::from(index))?;
            }
            Ok(())
        })
    }

    /// Confirms that the platform launched every member.
    pub fn launched(&self) -> Result<(), ExecutionError> {
        self.mutate(Coordinator::launch_complete)
    }

    /// Supplies the destination signal while the platform attaches local routes.
    pub fn signal<D: ApplicationDefinition>(&self) -> Result<&EmbassySignal, ExecutionError> {
        self.member::<D>()
            .map(|member| &self.signals[member.index()])
    }

    /// Retains a missing launch or another platform failure during startup.
    pub fn fail_launch<D: ApplicationDefinition>(&self, error: ExecutionError) {
        self.fail(self.member::<D>().ok(), ExecutionPhase::Preflight, error);
    }

    /// Initializes and drives one Enclave on its assigned executor.
    ///
    /// Assign one worker to each member. Call this method after successful launch.
    /// The first callback waits until every member finishes its factory.
    /// The application drops before this method records cleanup.
    pub async fn run_member<D, G, B>(
        &'static self,
        resources: DefinedResources<D, G>,
        origin: Instant,
        factory: impl FnOnce(&InitializationContext) -> Result<B, ExecutionError>,
    ) -> Result<(), ExecutionError>
    where
        D: ApplicationDefinition,
        G: IngressGate,
        B: Bindings<()> + IngressBinding<G::Value>,
    {
        let member = self.member::<D>().inspect_err(|error| {
            self.fail(None, ExecutionPhase::Preflight, *error);
        })?;
        let result = self.drive_member(member, resources, origin, factory).await;
        if let Err((phase, error)) = result {
            self.fail(Some(member), phase, error);
        }
        if let Err(error) = self.mutate(|members| members.cleanup_complete(member)) {
            self.fail(Some(member), ExecutionPhase::Cleanup, error);
            return Err(error);
        }
        result.map_err(|(_, error)| error)
    }

    /// Completes deployment reporting after the platform observes all worker bodies return.
    ///
    /// The caller must wait for every launched worker to finish application
    /// cleanup. Its executor can continue to run other tasks.
    pub fn finish(&self) -> Result<(), ExecutionError> {
        self.mutate(|members| {
            for index in 0..N {
                members.exited(MemberIndex::from(index))?;
            }
            match members.status() {
                DeploymentStatus::Succeeded => Ok(()),
                DeploymentStatus::Failed(failure) => Err(failure.error),
                DeploymentStatus::Pending => Err(ExecutionError::Invocation),
            }
        })
    }

    /// Resolves the checked schedule identity in the fixed roster.
    fn member<D: ApplicationDefinition>(&self) -> Result<MemberIndex, ExecutionError> {
        let id = D::schedule().enclave().enclave_id();
        self.coordinator.lock(|members| {
            members
                .borrow()
                .member(id)
                .ok_or(ExecutionError::StaleIdentity)
        })
    }

    /// Runs one prepared application and retains its first platform failure.
    async fn drive_member<D, G, B>(
        &'static self,
        member: MemberIndex,
        resources: DefinedResources<D, G>,
        origin: Instant,
        factory: impl FnOnce(&InitializationContext) -> Result<B, ExecutionError>,
    ) -> Result<(), (ExecutionPhase, ExecutionError)>
    where
        D: ApplicationDefinition,
        G: IngressGate,
        B: Bindings<()> + IngressBinding<G::Value>,
    {
        if resources.profile().epoch != self.epoch {
            return Err((ExecutionPhase::Preflight, ExecutionError::StaleIdentity));
        }
        if let Some(failure) = self.coordinator.lock(|members| members.borrow().failure()) {
            return Err((ExecutionPhase::Preflight, failure.error));
        }
        let app = resources
            .initialize_with_bindings(
                EmbassyClock::with_origin(self.epoch, origin),
                &self.signals[member.index()],
                factory,
            )
            .map_err(|error| (ExecutionPhase::Factory, error))?;
        let mut participant = Participant::new(app, member, self)
            .map_err(|error| (ExecutionPhase::Factory, error))?;
        self.mutate(|members| members.ready(member))
            .map_err(|error| (ExecutionPhase::Ready, error))?;
        match crate::run(&mut participant).await {
            Ok(Terminal::Graceful) => Ok(()),
            Ok(Terminal::Failed(error)) => Err((ExecutionPhase::Running, error)),
            Ok(_) => Err((ExecutionPhase::Running, ExecutionError::Invocation)),
            Err(error) => {
                self.fail(Some(member), ExecutionPhase::Running, error);
                crate::run(&mut participant)
                    .await
                    .map_err(|error| (ExecutionPhase::Cleanup, error))?;
                Err((ExecutionPhase::Running, error))
            }
        }
    }

    /// Serializes coordinator mutation and publishes notifications outside the lock.
    fn mutate<R>(&self, operation: impl FnOnce(&mut Members<N>) -> R) -> R {
        let (result, changed) = self.coordinator.lock(|members| {
            let mut members = members.borrow_mut();
            let revision = members.revision();
            let result = operation(&mut members);
            (
                result,
                revision != members.revision() || revision == u64::MAX,
            )
        });
        if changed {
            for signal in &self.signals {
                signal.publish();
            }
        }
        result
    }

    /// Publishes the first failure to all prepared members.
    fn fail(&self, member: Option<MemberIndex>, operation: ExecutionPhase, error: ExecutionError) {
        self.mutate(|members| {
            members.fail(FailureRecord {
                member,
                operation,
                error,
            })
        });
    }
}

impl<const N: usize> CoordinationAccess for &EmbassyDeployment<N> {
    fn revision(&self) -> u64 {
        self.coordinator.lock(|members| members.borrow().revision())
    }

    fn coordinate(
        &self,
        member: MemberIndex,
        command: CoordinationCommand,
    ) -> Result<CoordinationView, ExecutionError> {
        self.mutate(|members| members.coordinate(member, command))
    }
}
