use boomerang_builder::compiler::*;
use std::cell::RefCell;

#[allow(dead_code)]
struct Payload(std::rc::Rc<()>); // Deliberately no runtime payload traits.
struct Definition;
impl ComponentDefinition for Definition {
    type Ports = (TopologyInput<Payload>, TopologyOutput<Payload>);
    fn contract(&self) -> (&str, u64) {
        ("test", 1)
    }
    fn declare(
        &self,
        ctx: &mut ComponentTopology<'_>,
    ) -> Result<Self::Ports, TopologyAuthoringError> {
        Ok((ctx.input("in", 0)?, ctx.output("out", 1)?))
    }
}

#[test]
fn typed_connections_preserve_canonical_ids_and_reject_foreign_handles() {
    let mut app = TopologyDraft::new("application/a/b").unwrap();
    let enclave = app.enclave("a").unwrap();
    let a = app.component("a", Definition, &enclave).unwrap();
    let b = app.component("b", Definition, &enclave).unwrap();
    app.connect(&a.1, &b.0).unwrap();
    let mut other = TopologyDraft::new("application/a/b").unwrap();
    assert!(matches!(
        other.component("a", Definition, &enclave),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    let foreign = other.enclave("a").unwrap();
    let other_a = other.component("a", Definition, &foreign).unwrap();
    assert!(matches!(
        app.connect(&other_a.1, &b.0),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    assert!(matches!(
        app.connect_batch([
            PendingLink::connect(&b.1, &a.0),
            PendingLink::connect(&other_a.1, &b.0),
        ]),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    assert!(app.component("a", Definition, &enclave).is_err());
    let graph = app.finish().unwrap();
    assert_eq!(graph.connections().count(), 1);
    assert_eq!(graph.components().count(), 2);
    assert_eq!(graph.actions().count(), 4);
    assert_eq!(
        graph.connections().next().unwrap().0.to_string(),
        "boundary/a%2Fout/b%2Fin/c0"
    );
}

struct Failed<'a>(&'a RefCell<Option<TopologyOutput<Payload>>>);
impl ComponentDefinition for Failed<'_> {
    type Ports = ();
    fn contract(&self) -> (&str, u64) {
        ("test", 1)
    }
    fn declare(&self, ctx: &mut ComponentTopology<'_>) -> Result<(), TopologyAuthoringError> {
        *self.0.borrow_mut() = Some(ctx.output("out", 0)?);
        ctx.output::<Payload>("out", 1)?;
        Ok(())
    }
}
#[test]
fn failed_component_is_atomic_and_leaked_handles_stay_invalid() {
    let mut app = TopologyDraft::new("application/a").unwrap();
    let enclave = app.enclave("a").unwrap();
    let leaked = RefCell::new(None);
    assert!(app.component("a", Failed(&leaked), &enclave).is_err());
    let a = app.component("a", Definition, &enclave).unwrap();
    assert!(matches!(
        app.connect(leaked.borrow().as_ref().unwrap(), &a.0),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    let topology = app.finish().unwrap();
    assert_eq!(topology.ports().count(), 2);
    assert_eq!(topology.components().count(), 1);
}
#[test]
fn invalid_names_and_finish_validation_are_returned() {
    assert!(matches!(
        TopologyDraft::new(""),
        Err(TopologyAuthoringError::InvalidStableId(_))
    ));
    let mut app = TopologyDraft::new("app").unwrap();
    assert!(matches!(
        app.enclave(""),
        Err(TopologyAuthoringError::InvalidStableId(_))
    ));
    app.enclave("missing").unwrap();
    assert!(matches!(
        app.finish(),
        Err(TopologyAuthoringError::Topology(_))
    ));
}

#[test]
fn explicit_connection_semantics_preserve_delays_and_reject_foreign_handles() {
    use time::Duration;
    let mut app = TopologyDraft::new("application/a/b").unwrap();
    let enclave = app.enclave("a").unwrap();
    let a = app.component("a", Definition, &enclave).unwrap();
    let b = app.component("b", Definition, &enclave).unwrap();
    let logical = ConnectionSemantics::Logical {
        after: Some(Duration::milliseconds(1)),
    };
    let physical = ConnectionSemantics::Physical {
        after: Some(Duration::milliseconds(2)),
    };
    let mut other = TopologyDraft::new("application/a/b").unwrap();
    let foreign_enclave = other.enclave("a").unwrap();
    let foreign = other.component("a", Definition, &foreign_enclave).unwrap();
    for semantics in [logical, physical] {
        assert!(matches!(
            app.connect_with_semantics(&foreign.1, &b.0, semantics),
            Err(TopologyAuthoringError::ForeignHandle)
        ));
        assert!(matches!(
            app.connect_with_semantics(&a.1, &foreign.0, semantics),
            Err(TopologyAuthoringError::ForeignHandle)
        ));
        app.connect_with_semantics(&a.1, &b.0, semantics).unwrap();
    }
    let topology = app.finish().unwrap();
    let connections = topology
        .connections()
        .map(|(id, connection)| (id.to_string(), connection.semantics()))
        .collect::<Vec<_>>();
    assert_eq!(
        connections,
        vec![
            ("boundary/a%2Fout/b%2Fin/c0".into(), logical),
            ("boundary/a%2Fout/b%2Fin/c1".into(), physical)
        ]
    );
}

#[test]
fn one_graph_supports_independent_placements() -> anyhow::Result<()> {
    let mut app = TopologyDraft::new("pair")?;
    let leaked = RefCell::new(None);
    assert!(app.instance("a", Failed(&leaked)).is_err());
    let a = app.instance("a", Definition)?;
    let b = app.instance("b", Definition)?;
    assert!(app
        .connect(leaked.borrow().as_ref().unwrap(), &b.ports.0)
        .is_err());
    app.connect(&a.ports.1, &b.ports.0)?;
    let graph = app.finish()?;
    let mut other = TopologyDraft::new("pair")?;
    let foreign = other.instance("a", Definition)?;
    let mut other_deployment = DeploymentBuilder::new(&graph);
    let wrong = other_deployment.federate("host")?;
    let mut plan = DeploymentBuilder::new(&graph);
    let host = plan.federate("host")?;
    assert!(plan.assign(&foreign, &host).is_err());
    assert!(plan.assign(&a, &wrong).is_err());
    plan.assign(&a, &host)?;
    assert!(plan.assign(&a, &host).is_err());
    assert!(plan.finish().is_err());

    for (explicit, distributed, enclaves, boundaries) in [
        (0, false, 1, 0),
        (1, false, 2, 0),
        (2, false, 1, 0),
        (0, true, 2, 1),
    ] {
        let mut plan = DeploymentBuilder::new(&graph);
        let host = plan.federate("host")?;
        if explicit == 0 {
            plan.assign(&a, &host)?;
            let member = if distributed {
                plan.federate("peer")?
            } else {
                host
            };
            plan.assign(&b, &member)?;
        } else {
            let worker = plan.enclave(&host, "worker")?;
            assert!(plan.enclave(&host, "worker").is_err());
            plan.assign(&a, &worker)?;
            if explicit == 2 {
                plan.assign(&b, &worker)?;
            } else {
                plan.default_destination(&host)?;
            }
        }
        let placement = plan.finish()?;
        assert_eq!(placement.topology().enclaves().count(), enclaves);
        assert_eq!(placement.boundaries().count(), boundaries);
        assert_eq!(placement.local_member().is_none(), distributed);
        assert!(placement.topology().components().eq(graph.components()));
        assert!(placement.topology().ports().eq(graph.ports()));
        assert!(placement.topology().connections().eq(graph.connections()));
    }
    let mut reverse = DeploymentBuilder::new(&graph);
    let host = reverse.federate("host")?;
    reverse.assign(&b, &host)?;
    reverse.assign(&a, &host)?;
    let reverse = reverse.finish()?;
    let implicit = DeploymentBuilder::local(&graph)?;
    assert_eq!(implicit.topology(), reverse.topology());
    assert_eq!(implicit.assignments(), reverse.assignments());
    assert_eq!(graph.enclaves().count(), 0);
    Ok(())
}

#[test]
fn restoring_raw_records_cannot_authorize_a_failed_declaration() {
    #[derive(Default)]
    struct Capture {
        spare: RefCell<Option<TopologyDraft>>,
        ports: RefCell<Option<<Definition as ComponentDefinition>::Ports>>,
    }
    impl ComponentDefinition for &Capture {
        type Ports = ();
        fn contract(&self) -> (&str, u64) {
            ("test", 1)
        }
        fn declare(&self, ctx: &mut ComponentTopology<'_>) -> Result<(), TopologyAuthoringError> {
            self.ports.replace(Some(Definition.declare(ctx)?));
            let mut spare = TopologyDraft::new("app")?;
            std::mem::swap(ctx.builder(), spare.records());
            self.spare.replace(Some(spare));
            Err(TopologyAuthoringError::ForeignHandle)
        }
    }

    let mut draft = TopologyDraft::new("app").unwrap();
    let capture = Capture::default();
    assert!(draft.instance("a", &capture).is_err());
    let mut spare = capture.spare.take().unwrap();
    std::mem::swap(draft.records(), spare.records());
    let (input, output) = capture.ports.take().unwrap();
    assert!(matches!(
        draft.connect(&output, &input),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
}
