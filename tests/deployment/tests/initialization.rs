//! Check one-time configuration and partial setup cleanup in generated deployments.
#[path = "../src/initialization.rs"]
mod initialization;
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/initialization.rs"));
}

#[test]
fn failed_child_releases_parent_after_one_configuration() {
    use boomerang_runtime::{
        error::{ExecutionError, SetupError},
        execution::setup::{ExecutionProfile, Pacing},
        time::ExecutionEpoch,
    };
    use std::sync::atomic::Ordering;
    let epoch = ExecutionEpoch(1);
    let (subscriber, capture) =
        tracing_bounded::BoundedSubscriber::new(Default::default()).unwrap();
    let _producer = capture.prepare_current_thread().unwrap();
    let result = tracing::subscriber::with_default(subscriber, || {
        generated::GeneratedApplication::with_platform_and_diagnostics(
            ExecutionProfile {
                epoch,
                pacing: Pacing::Logical,
                physical_mapping: true,
                allow_execute_late: false,
            },
            boomerang_hosted::NativeClock::new().bind(epoch),
            boomerang_runtime::execution::failure::DeterministicSignal::default(),
            generated::StateFactories::default(),
            boomerang_hosted::diagnostics(),
        )
    });
    assert!(capture.snapshot().iter().any(|record| record
        .fields
        .iter()
        .any(|field| field.name == "reason"
            && field.value == tracing_bounded::Value::Str("factory".into()))));
    assert!(matches!(
        result,
        Err(SetupError::Factory(ExecutionError::Invocation))
    ));
    assert_eq!(initialization::FACTORIES.load(Ordering::SeqCst), 1);
    assert_eq!(initialization::DROPS.load(Ordering::SeqCst), 1);
}
