//! Deferred root selection must preserve typed wiring and contract identity.
use boomerang::prelude::*;

#[derive(Default, Interface)]
#[interface(contract = "tests.source", contract_version = 7)]
struct Required {
    value: Output<u32>,
}

#[derive(Default, Interface)]
#[interface(contract = "tests.source", contract_version = 7)]
struct Provided {
    value: Output<u32>,
}

#[derive(Default, Reactor)]
#[reactor(interface=Required)]
struct DefaultSource;
#[reactions]
impl DefaultSource {
    #[reaction(startup)]
    fn publish(&self, mut value: Out<u32>) -> ReactionResult {
        value.set(1)
    }
}

#[derive(Default, Reactor)]
#[children(source: DefaultSource)]
struct Composite;
#[reactions]
impl Composite {}

struct Config(u32);
#[derive(Reactor)]
#[reactor(interface=Provided,config=Config)]
struct Replacement(u32);
#[reactions]
impl Replacement {
    #[init]
    fn new(config: Config) -> Self {
        Self(config.0)
    }
    #[reaction(startup)]
    fn publish(&self, mut value: Out<u32>) -> ReactionResult {
        value.set(self.0)
    }
}

#[derive(Default, Reactor)]
#[interface(value: Input<u32>)]
struct Sink(u32);
#[reactions]
impl Sink {
    #[reaction]
    fn receive(&mut self, value: &u32) {
        self.0 = *value;
    }
}

#[test]
fn deployment_rebinds_links_and_keeps_defaults() -> anyhow::Result<()> {
    let mut builder = ApplicationBuilder::new("defaults")?;
    let source = builder.component::<DefaultSource>("source", ())?;
    let composite = builder.component::<Composite>("composite", ())?;
    let sink = builder.component::<Sink>("sink", ())?;
    builder.connections([connect(&source.ports.value, &sink.ports.value)])?;
    let application = builder.finish()?;
    use boomerang::builder::compiler::{PlacementBuilder, ResolveError};
    let resolve = || {
        application
            .deployment()
            .include_only([source.id(), sink.id()])?
            .bind::<Replacement>(&source, Config(42))?
            .resolve_with_bounds(Default::default())
    };
    let resolved = resolve()?;
    let other = application
        .deployment()
        .resolve_with_bounds(Default::default())?;
    let nested = boomerang::builder::compiler::ReactorDeclaration::instance_id("composite/source")?;
    assert_eq!(
        other
            .graph()
            .topology()
            .component(&nested)
            .unwrap()
            .contract_version(),
        7
    );
    let mut foreign = ApplicationBuilder::new("defaults")?;
    let duplicate = foreign.contract::<Required>("source")?;
    assert!(resolved.instance(&duplicate).is_err());
    assert!(resolved.instance(&composite).is_err());
    let topology = resolved.topology();
    assert_eq!(
        topology.component(source.id()).unwrap().contract_version(),
        7
    );
    let mut placement = PlacementBuilder::new(topology);
    let host = placement.federate("host")?;
    let local = placement.enclave(&host, "local")?;
    assert!(matches!(
        placement.assign(other.instance(&source)?, &local),
        Err(ResolveError::ForeignHandle)
    ));
    placement.assign(resolved.instance(&source)?, &local)?;
    placement.assign(resolved.instance(&sink)?, &local)?;
    placement.finish()?;
    // Hosted installation has no target bindings, even when its ports match.
    let authored = boomerang::builder::authoring::AuthoredApplication::from(resolved.into_graph());
    assert_eq!(authored.bindings[source.id()].state, "Replacement");
    assert!(application
        .deployment()
        .include_only([sink.id()])?
        .resolve_with_bounds(Default::default())
        .is_err());
    let selected = application
        .deployment()
        .bind::<Replacement>(&source, Config(42))?
        .compile()?;
    assert_eq!(
        selected
            .topology()
            .component(source.id())
            .unwrap()
            .contract_version(),
        7
    );
    for (compiled, expected) in [(selected, 42), (application.deployment().compile()?, 1)] {
        let run = compiled.run_logical(None)?;
        assert_eq!(run.state::<Sink>("sink").unwrap().0, expected);
    }
    Ok(())
}

#[derive(Default, Interface)]
#[interface(contract = "tests.source", contract_version = 6)]
struct Previous {
    value: Output<u32>,
}

#[derive(Default, Interface)]
#[interface(contract = "tests.source", contract_version = 7)]
struct Incompatible {
    value: Output<i32>,
}

#[test]
fn validates_choices_at_the_deployment_boundary() -> anyhow::Result<()> {
    let mut builder = ApplicationBuilder::new("selection")?;
    let source = builder.contract::<Required>("source")?;
    let previous = builder.contract::<Previous>("previous")?;
    let incompatible = builder.contract::<Incompatible>("incompatible")?;
    let mut other = ApplicationBuilder::new("other")?;
    let foreign = other.contract::<Required>("source")?;
    let unknown = other.contract::<Required>("unknown")?;
    let application = builder.finish()?;
    assert!(application.deployment().compile().is_err());
    assert!(application
        .deployment()
        .bind::<DefaultSource>(&foreign, ())
        .is_err());
    assert!(application
        .deployment()
        .bind::<DefaultSource>(&previous, ())
        .is_err());
    assert!(application
        .deployment()
        .bind::<DefaultSource>(&incompatible, ())
        .is_err());
    assert!(application
        .deployment()
        .bind::<DefaultSource>(&source, ())?
        .bind::<DefaultSource>(&source, ())
        .is_err());
    assert!(application
        .deployment()
        .include_only([source.id(), source.id()])
        .is_err());
    assert!(application
        .deployment()
        .include_only([unknown.id()])
        .is_err());
    application
        .deployment()
        .include_only([source.id()])?
        .bind::<DefaultSource>(&source, ())?
        .compile()?;
    Ok(())
}
