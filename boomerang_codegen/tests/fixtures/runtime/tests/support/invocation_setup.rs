/// Construct independent scheduler and binding owners for frame tests and benchmarks.
fn invocation_fixture() -> (
    runtime::sched::machine::Machine<'static, Storage, runtime::sched::effects::NoDeferred>,
    <Definition as runtime::execution::application::ApplicationDefinition>::Gate,
    ApplicationBindings,
) {
    use runtime::execution::{
        application::{ApplicationDefinition, InitializationContext},
        setup::{ExecutionProfile, Pacing, Prepared},
    };
    let epoch = runtime::time::ExecutionEpoch(1);
    let local = Definition::schedule();
    let prepared = Prepared::new(
        local.reborrow(),
        ExecutionProfile {
            epoch,
            pacing: Pacing::Logical,
            physical_mapping: false,
            allow_execute_late: false,
        },
        Definition::REGISTRY,
        false,
    )
    .unwrap();
    let machine = runtime::sched::machine::Machine::new(
        prepared,
        Definition::storage().unwrap(),
        runtime::sched::effects::NoDeferred,
    )
    .unwrap();
    let mut gate = Definition::admission(local, epoch).unwrap();
    let bindings = InitializationContext::with_resources(&machine, &mut gate, |initialization| {
        ApplicationBindings::new(initialization, StateFactories::default())
    }).unwrap();
    (machine, gate, bindings)
}
