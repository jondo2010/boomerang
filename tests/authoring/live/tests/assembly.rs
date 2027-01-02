//! Check configuration ownership independently of port shape.
use rx::{reactions, ApplicationBuilder, Child, Error, Reactor, Resources};
use std::{cell::Cell, rc::Rc};

struct Config {
    value: String,
    initialized: Rc<Cell<usize>>,
}

#[derive(Reactor)]
#[reactor(config=Config)]
struct ChildState(String);
#[reactions]
impl ChildState {
    #[init]
    fn new(config: Config) -> Self {
        config.initialized.set(config.initialized.get() + 1);
        Self(config.value)
    }
}

struct Alternative(String);
#[reactions(ChildState)]
impl Alternative {
    #[init]
    fn new(config: Config) -> Self {
        config.initialized.set(config.initialized.get() + 1);
        Self(config.value)
    }
}

#[derive(Resources)]
struct Children {
    // The alternative implementation comes first in declaration order and last in path order.
    third: Child<ChildState>,
    first: Child<ChildState>,
    second: Child<ChildState>,
}
struct Root;
impl Reactor for Root {
    type Interface = ();
    type Resources = Children;
    type Config = (Rc<Cell<usize>>, Rc<Cell<usize>>);
    fn configure((configured, initialized): &Self::Config) -> Result<Children, Error> {
        configured.set(configured.get() + 1);
        let child = |value: &str| {
            Child::new(Config {
                value: value.into(),
                initialized: initialized.clone(),
            })
        };
        Ok(Children {
            first: child("one")?,
            second: child("two")?,
            third: child("three")?.select::<Alternative>(),
        })
    }
}
#[reactions]
impl Root {
    #[init]
    fn new(_: (Rc<Cell<usize>>, Rc<Cell<usize>>)) -> Self {
        Self
    }
}

#[test]
fn parent_owns_move_only_configuration_and_selects_implementation() -> anyhow::Result<()> {
    let configured = Rc::new(Cell::new(0));
    let initialized = Rc::new(Cell::new(0));
    let mut app = ApplicationBuilder::immediate("assembly")?;
    let root = app.component::<Root>("main", (configured.clone(), initialized.clone()))?;
    assert_eq!(configured.get(), 1);
    assert_eq!(initialized.get(), 0);
    // Building a target schedule must preserve the same graph and move-only factories.
    let graph = app.finish()?;
    let target = format!(
        "{}-unknown-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    let _program = graph.compile_for(&target)?;
    let mut placement = rx::builder::compiler::PlacementBuilder::new(graph.topology());
    let host = placement.federate("host")?;
    let worker = placement.named_enclave(&host, "worker")?;
    placement.assign(&root, &worker)?;
    let plan = placement.finish()?;
    assert!(plan.belongs_to(graph.topology()));
    assert_eq!(configured.get(), 1);
    assert_eq!(initialized.get(), 0);
    let run = graph.run_logical(None)?;
    assert_eq!(run.state::<ChildState>("main/first").unwrap().0, "one");
    assert_eq!(run.state::<ChildState>("main/second").unwrap().0, "two");
    assert_eq!(run.state::<Alternative>("main/third").unwrap().0, "three");
    assert_eq!(initialized.get(), 3);
    Ok(())
}

#[test]
fn late_child_collision_keeps_the_tree_available_for_retry() -> anyhow::Result<()> {
    let mut graph = ApplicationBuilder::immediate("transaction")?;
    let counter = Rc::new(Cell::new(0));
    let config = || Config {
        value: "original".into(),
        initialized: counter.clone(),
    };
    graph.component::<ChildState>("existing", config())?;
    graph.register::<Alternative>("ChildState")?;
    let configured = Rc::new(Cell::new(0));
    assert!(graph
        .component::<Root>("bad", (configured, counter.clone()))
        .is_err());
    graph.component::<ChildState>("bad", config())?;
    assert_eq!(counter.get(), 0);
    graph.finish()?.run_logical(None)?;
    assert_eq!(counter.get(), 2);
    Ok(())
}

#[derive(Default)]
enum Phase {
    #[default]
    Active,
    Inactive,
}
impl rx::Mode for Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
        }
    }
}
#[derive(Resources)]
struct Scoped {
    phase: rx::Modes<Phase>,
    #[mode(Phase::Active)]
    nodes: [Child<ChildState>; 2],
    #[mode(Phase::Inactive)]
    idle: Child<ChildState>,
}
struct Owner;
impl Reactor for Owner {
    type Interface = ();
    type Resources = Scoped;
    type Config = Rc<Cell<usize>>;
    fn configure(count: &Self::Config) -> Result<Scoped, Error> {
        let child = |value: &str| {
            Child::new(Config {
                value: value.into(),
                initialized: count.clone(),
            })
        };
        Ok(Scoped {
            phase: Default::default(),
            nodes: [child("left")?, child("right")?],
            idle: child("idle")?,
        })
    }
}
#[reactions]
impl Owner {
    #[init]
    fn new(_: Rc<Cell<usize>>) -> Self {
        Self
    }
}
#[test]
fn scoped_children_keep_distinct_state_and_owner() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("scoped")?;
    app.component::<Owner>("main", Rc::new(Cell::new(0)))?;
    let graph = app.finish()?;
    let rows = graph
        .topology()
        .reactors()
        .filter_map(|(id, r)| Some((id.to_string(), r.scope_mode()?.to_string())))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("main/idle".into(), "main/inactive".into()),
            ("main/nodes/#b0".into(), "main/active".into()),
            ("main/nodes/#b1".into(), "main/active".into())
        ]
    );
    let run = graph.run_logical(None)?;
    assert_eq!(run.state::<ChildState>("main/nodes[0]").unwrap().0, "left");
    assert_eq!(run.state::<ChildState>("main/nodes[1]").unwrap().0, "right");
    Ok(())
}

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
struct StartupConfig {
    stop: rx::StopHandle,
    fail: bool,
    drops: Arc<AtomicUsize>,
}
#[derive(Reactor)]
#[reactor(config=StartupConfig)]
struct Startup(Arc<AtomicUsize>, rx::StopHandle);
#[reactions]
impl Startup {
    #[init(fallible)]
    fn new(config: StartupConfig) -> Result<Self, Error> {
        if config.fail {
            return Err("startup failed");
        }
        Ok(Self(config.drops, config.stop))
    }
}
impl Drop for Startup {
    fn drop(&mut self) {
        assert!(
            self.1.request().is_err(),
            "inbox still open during rollback"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[test]
fn startup_failure_releases_initialized_states() -> anyhow::Result<()> {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut app = ApplicationBuilder::immediate("startup")?;
    let stop = app.stop_handle();
    for (path, fail) in [("a", false), ("b", true), ("c", false)] {
        app.component::<Startup>(
            path,
            StartupConfig {
                stop: stop.clone(),
                fail,
                drops: drops.clone(),
            },
        )?;
    }
    let graph = app.finish()?;
    let compiled = graph.compile()?;
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let error = compiled
        .run_logical(None)
        .err()
        .expect("second factory fails");
    assert_eq!(error.to_string(), "startup failed");
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn schedule_rejects_incompatible_configuration_before_startup() -> anyhow::Result<()> {
    let initialized = Rc::new(Cell::new(0));
    let graph = |paths: [&str; 2]| -> anyhow::Result<_> {
        let mut app = ApplicationBuilder::immediate("reuse")?;
        for path in paths {
            app.component::<ChildState>(
                path,
                Config {
                    value: path.into(),
                    initialized: initialized.clone(),
                },
            )?;
        }
        app.finish()
    };
    let (schedule, _) = graph(["a", "b"])?.compile()?.into_parts();
    let (_, foreign) = graph(["a", "b"])?.compile()?.into_parts();
    for configuration in [
        foreign,
        graph(["b", "a"])?.into_configuration()?,
        graph(["a", "c"])?.into_configuration()?,
    ] {
        assert!(schedule.run(configuration, Default::default()).is_err());
        assert_eq!(initialized.get(), 0);
    }
    Ok(())
}
