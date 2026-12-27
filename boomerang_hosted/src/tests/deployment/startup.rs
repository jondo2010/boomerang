//! Public startup behavior through native deployment execution.

use super::*;
use crate::BindingSetup;
use boomerang_runtime::execution::application::DefinedResources;

struct RejectSecond(AtomicUsize);
impl WorkerLauncher for RejectSecond {
    fn launch(
        &self,
        name: String,
        job: Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<JoinHandle<()>> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err(std::io::Error::other("injected launch refusal"));
        }
        std::thread::Builder::new().name(name).spawn(job)
    }
}

#[test]
fn resources_all_validate_before_any_factory() {
    #[cfg(feature = "bounded-tracing")]
    let (subscriber, capture) =
        tracing_bounded::BoundedSubscriber::new(Default::default()).unwrap();
    #[cfg(feature = "bounded-tracing")]
    let _subscriber = tracing::subscriber::set_default(subscriber);
    let factories = Arc::new(AtomicUsize::new(0));
    let mut runner = DeploymentRunner::new(options());
    let count = factories.clone();
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    let count = factories.clone();
    runner
        .add::<Definition<1, true>>(images::profile(), clock(), move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    assert!(runner.run().failure.is_some());
    #[cfg(feature = "bounded-tracing")]
    assert!(capture.snapshot().iter().any(|record| record
        .fields
        .iter()
        .any(|field| field.name == "reason"
            && field.value == tracing_bounded::Value::Str("preflight".into()))));
    assert_eq!(factories.load(Ordering::SeqCst), 0);
}

#[test]
fn all_factories_finish_before_any_reaction_or_input_export() {
    let calls = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Barrier::new(2));
    let (ready, held) = mpsc::channel();
    let mut runner = DeploymentRunner::new(options());
    let count = calls.clone();
    let inputs = runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                CallbackOutcome::unit()
            }))
        })
        .unwrap();
    let barrier = release.clone();
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            ready.send(()).unwrap();
            barrier.wait();
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    let owner = std::thread::spawn(move || super::launch(runner));
    held.recv().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(inputs.get().is_none());
    release.wait();
    let mut execution = owner.join().unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while inputs.get().is_none() {
        assert!(Instant::now() < limit, "startup did not publish inputs");
        std::thread::yield_now();
    }
    let report = execution.join().clone();
    assert!(report.failure.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn launch_failure_retains_the_launched_worker_and_runs_no_factory() {
    let count = Arc::new(AtomicUsize::new(0));
    let mut opts = options();
    opts.launcher = Arc::new(RejectSecond(AtomicUsize::new(0)));
    let mut runner = DeploymentRunner::new(opts);
    let seen = count.clone();
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    let seen = count.clone();
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    let mut failed = super::launch(runner);
    let report = failed.join();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(report.workers[&EnclaveId::new("first")].joined);
    assert!(!report.workers[&EnclaveId::new("second")].joined);
    assert!(matches!(
        report.failure.as_ref().unwrap().cause,
        FailureCause::Launch(_)
    ));
}

#[test]
fn worker_local_binding_resources_are_retained_before_factories() {
    let acquired = Arc::new(AtomicUsize::new(0));
    let mut runner = DeploymentRunner::new(options());
    let prepared = acquired.clone();
    let factories = acquired.clone();
    runner
        .add_with_resources::<Definition<0>, _>(
            images::profile(),
            clock(),
            move |_| {
                prepared.fetch_add(1, Ordering::SeqCst);
                Ok(Rc::new(Cell::new(7)))
            },
            move |_, retained| {
                assert_eq!(factories.load(Ordering::SeqCst), 2);
                assert_eq!(retained.get(), 7);
                Ok(Body::new(CallbackOutcome::unit))
            },
        )
        .unwrap();
    let prepared = acquired.clone();
    runner
        .add_with_binding_setup(
            DefinedResources::<Definition<1>>::prepare(images::profile()).unwrap(),
            clock(),
            BindingSetup::prepare_resources(move |_| {
                prepared.fetch_add(1, Ordering::SeqCst);
                Ok(Rc::new(Cell::new(11)))
            })
            .initialize_bindings(move |_, retained| {
                assert_eq!(acquired.load(Ordering::SeqCst), 2);
                assert_eq!(retained.get(), 11);
                Ok(Body::new(CallbackOutcome::unit))
            }),
        )
        .unwrap();
    let mut execution = super::launch(runner);
    assert!(execution.join().failure.is_none());
}

#[test]
fn compiled_target_and_selected_enclave_identity_fail_before_factories() {
    let images: &'static [_] = Box::leak(Box::new([images::IMAGE.clone()]));
    let image = FederateImageView::new(
        FederateImage::new(
            FederateId::new("app"),
            TargetId::new("host"),
            RuntimeBackendId::new("native"),
            tinymap::IndexSpan::new(0, 1),
        ),
        images,
    )
    .unwrap();
    assert!(DeploymentRunner::<NativeClock>::for_federate(
        FederateImageView::new(image.descriptor().clone(), images).unwrap(),
        TargetId::new("board"),
        RuntimeBackendId::new("native"),
        options()
    )
    .is_err());
    let mut runner = DeploymentRunner::for_federate(
        image,
        TargetId::new("host"),
        RuntimeBackendId::new("native"),
        options(),
    )
    .unwrap();
    runner
        .add::<Definition<0>>(images::profile(), clock(), |_| {
            panic!("wrong compiled identity reached factory")
        })
        .unwrap();
    let mut failure = super::launch(runner);
    assert!(failure.join().failure.is_some());
}

#[test]
fn native_clock_epoch_is_checked_before_authored_factory() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(
            images::profile(),
            NativeClock::new().bind(ExecutionEpoch(2)),
            move |_| {
                observed.fetch_add(1, Ordering::SeqCst);
                Ok(Body::new(CallbackOutcome::unit))
            },
        )
        .unwrap();
    let result = runner.run();
    let no_factory = count.load(Ordering::SeqCst) == 0;
    let failed = result.failure.is_some();
    drop(result);
    assert!(
        no_factory && failed,
        "foreign clock epoch reached an authored factory"
    );
}

#[test]
fn registration_defers_factories_until_run() {
    let constructed = Arc::new(AtomicUsize::new(0));
    let seen = constructed.clone();
    let mut runner = DeploymentRunner::new(options());
    let inputs = runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(CallbackOutcome::unit))
        })
        .unwrap();
    assert_eq!(constructed.load(Ordering::SeqCst), 0);
    assert!(inputs.get().is_none());
    let report = runner.run();
    assert!(report.failure.is_none());
    assert_eq!(constructed.load(Ordering::SeqCst), 1);
    assert!(report.workers[&EnclaveId::new("first")].joined);
}
