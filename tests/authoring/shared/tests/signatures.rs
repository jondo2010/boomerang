//! Observable adapter results and declaration failures. No event delivery.
use core::time::Duration;
use rx::{
    plan::{build, build_with},
    *,
};
use std::{any::Any, cell::RefCell};
#[derive(Default, Interface)]
struct Pair {
    left: Input<Option<u32>>,
    right: Input<Option<u32>>,
}
type Observation = Option<Option<u32>>;
type Maybe<'a> = Option<&'a Option<u32>>;
#[derive(Default, Reactor)]
#[reactor(interface=Pair)]
struct Observe(Vec<(Observation, Observation)>);
#[reactions]
impl Observe {
    #[reaction]
    fn both(
        &mut self,
        #[trigger(left)] right: Maybe,
        #[trigger(right)] left: Option<&Option<u32>>,
    ) {
        self.0.push((right.copied(), left.copied()));
    }
    #[reaction]
    fn swapped(&mut self, #[trigger(left)] left: Maybe, #[trigger(right)] right: Maybe) {
        self.0.push((left.copied(), right.copied()));
    }
}
#[derive(Interface, Default)]
struct Competing {
    left: Input<u32>,
    right: Input<bool>,
}
// Hand-written descriptors still exercise the builder's independent checks.
macro_rules! invalid {
    ($state:ident,$ports:ty,[$($trigger:literal),*],[$($arg:expr),*]) => {
        #[derive(Reactor)]
        #[reactor(interface=$ports)]
        struct $state;
        impl Describe for $state {
            type Declaration=Self;
            fn describe<T>(emit:impl FnOnce(&[Signature<'_>])->T)->T{
                emit(&[Signature{id:"read",mutable:false,priority:0,effect:None,mode:"",deadline:None,
                    triggers:&[$($trigger),*],args:&[$($arg),*]}])
            }
        }
    };
}
invalid!(Ambiguous, Competing, [], [<&u32>::arg("", false)]);
invalid!(Unbound, Pair, [], [Maybe::arg("", false)]);
invalid!(
    Required,
    Pair,
    ["left", "right"],
    [<&Option<u32>>::arg("left", false).bind(Binding::Read)]
);
invalid!(
    NoTriggers,
    Pair,
    [],
    [
        Maybe::arg("left", false).bind(Binding::Read),
        Maybe::arg("right", false).bind(Binding::Read)
    ]
);
invalid!(Wrong, Competing, [], [<&bool>::arg("left", true)]);
type Ref<'a> = &'a u32;
type OutputCap<'a> = Out<'a, u32>;
type ResultAlias = ReactionResult;
#[derive(Reactor)]
#[reactor(interface=contracts::GainPorts)]
struct Rename;
#[reactions]
impl Rename {
    #[reaction]
    fn x(&self, x: &u32, mut y: Out<u32>) -> ReactionResult {
        y.set(*x)
    }
    #[reaction]
    fn y(&self, y: Ref, mut x: OutputCap) -> ResultAlias {
        x.set(*y)
    }
    #[reaction(startup)]
    fn failed(&self) -> ResultAlias {
        Err("application error")
    }
}

#[derive(Debug)]
struct Ticket(u32);
impl PortPayload for Ticket {
    const KEY: SchemaKey = SchemaKey::new("test/ticket/v1");
}
#[derive(Default)]
enum Run {
    #[default]
    Idle,
    Active,
}
impl Mode for Run {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Active => "active",
        }
    }
}
#[derive(Resources, Default)]
struct Inner {
    mode: Modes<Run>,
}
#[derive(Resources, Default)]
struct Duplicate {
    nested: Inner,
    mode: Modes<Run>,
}
#[derive(Reactor)]
#[reactor(resources=Duplicate)]
struct Two;
#[reactions]
impl Two {
    #[reaction(startup)]
    fn start(&self) {}
}

#[derive(Default)]
struct Other;
impl Mode for Other {
    fn name(self) -> &'static str {
        "active"
    }
}
#[derive(Resources, Default)]
struct ForeignScope {
    nested: Inner,
    #[mode(Other)]
    work: Logical<()>,
}
#[derive(Reactor)]
#[reactor(resources=ForeignScope)]
struct WrongGroup;
#[reactions]
impl WrongGroup {
    #[reaction(startup)]
    fn start(&self) {}
}

#[derive(Resources)]
struct Local {
    again: Logical<Ticket>,
    tick: Timer,
    once: Once,
    limit: Deadline,
    nested: Inner,
}
struct Controller;
impl Reactor for Controller {
    type Config = u64;
    type Interface = contracts::GainPorts;
    type Resources = Local;
    fn configure(n: &u64) -> Result<Local, Error> {
        Ok(Local {
            again: Logical::new(5),
            tick: Timer::periodic(*n),
            once: Once(3),
            limit: Deadline(*n / 2),
            nested: Inner::default(),
        })
    }
}
#[reactions]
impl Controller {
    #[reaction]
    fn repeat(
        &self,
        #[trigger(again)] current: &Ticket,
        #[schedule(again)] mut next: Schedule<Ticket>,
        mut out: Out<u32>,
        stop: Stop,
    ) -> ReactionResult {
        next.now(Ticket(current.0 + 1))?;
        out.set(current.0)?;
        next.after(9, Ticket(current.0 + 2))?;
        stop.request()?;
        let rejected = next.now(Ticket(4)).unwrap_err();
        assert_eq!((rejected.reason, rejected.value.0), ("full", 4));
        Ok(())
    }
    #[reaction(tick)]
    #[priority(2)]
    #[mode(Run::Active)]
    #[deadline(limit, safe)]
    fn control(&self, tag: Tag, clock: PhysicalClock, bank: BankInfo, deadline: DeadlineInfo) {
        assert_eq!(
            (tag, clock.0, bank.0, deadline.0),
            (Tag::new(Duration::from_nanos(7), 1u64 << 40), 11, 2, 10)
        );
    }
    #[effect]
    fn safe(&self, #[read(input)] last: Option<&u32>, mut output: Out<u32>) -> DirectOutcome {
        output.set(*last.unwrap_or(&0)).unwrap();
        DirectOutcome::Failed
    }
    #[reaction(startup)]
    #[priority(1)]
    fn start(&mut self, #[reset(Run::Active)] go: Transition) -> ReactionResult {
        go.request()
    }
    #[reaction(once)]
    #[priority(1)]
    fn pause(&self, #[history(Run::Idle)] back: Transition) -> ReactionResult {
        back.request()
    }
    #[reaction(reset)]
    #[mode(Run::Active)]
    fn reset(&self) {}
}
#[derive(Default)]
struct Journal(RefCell<Vec<String>>);
impl Sink for Journal {
    fn publish(&self, target: Destination<'_>, value: &mut dyn Publication) -> ReactionResult {
        let path = target.path;
        let v = value
            .option()
            .downcast_mut::<Option<u32>>()
            .unwrap()
            .take()
            .unwrap();
        self.0.borrow_mut().push(format!("{path}={v}"));
        Ok(())
    }
    fn command(&self, role: Role, path: &str, delay: u64, value: &mut dyn Any) -> ReactionResult {
        let mut log = self.0.borrow_mut();
        if role == Role::Schedule {
            if log.len() >= 4 {
                return Err("full");
            }
            let v = value
                .downcast_mut::<Option<Ticket>>()
                .unwrap()
                .take()
                .unwrap();
            log.push(format!("{path}+{delay}={}", v.0));
        } else {
            log.push(format!("{role:?}{path}"))
        }
        Ok(())
    }
}
#[test]
fn signatures() -> Result<(), String> {
    for (result, expected) in [
        (
            build::<Ambiguous>(&()),
            "Ambiguous::read argument 0: ambiguous binding [left, right]",
        ),
        (build::<Unbound>(&()), "ambiguous"),
        (
            build::<Required>(&()),
            "Required::read argument 0: presence not guaranteed for left",
        ),
        (build::<NoTriggers>(&()), "select triggers"),
        (
            build::<Wrong>(&()),
            "Wrong::read argument 0: payload mismatch left",
        ),
        (build::<Two>(&()), "multiple mode"),
        (
            build::<WrongGroup>(&()),
            "does not match the declared mode group",
        ),
        (build::<Controller>(&20), "clock unavailable"),
    ] {
        let message = result.unwrap_err();
        println!("{message}");
        assert!(message.contains(expected));
    }
    let sink = Journal::default();
    let plan = build::<Rename>(&())?;
    let methods = plan.methods().collect::<Vec<_>>();
    assert_eq!(methods[0].args(), methods[1].args());
    for m in &methods[..2] {
        m.call(&mut Rename, &[("input", &23u32)], &sink)?.1?;
    }
    assert_eq!(sink.0.take(), ["output=23", "output=23"]);
    assert_eq!(
        methods[2].call(&mut Rename, &[], &sink),
        Ok((OutputOutcome::NotReported, Err("application error")))
    );
    let mut observer = Observe::default();
    for m in build::<Observe>(&())?.methods() {
        assert_eq!(m.triggers(), ["left", "right"]);
        m.call(&mut observer, &[("left", &None::<u32>)], &sink)?.1?;
        m.call(
            &mut observer,
            &[("left", &Some(1u32)), ("right", &Some(2u32))],
            &sink,
        )?
        .1?;
    }
    let expected = [(Some(None), None), (Some(Some(1)), Some(Some(2)))];
    assert_eq!(observer.0, expected.repeat(2));
    Ok(())
}
#[test]
fn commands_and_handlers() -> Result<(), String> {
    let sink = Journal::default();
    let info = Info {
        tag: Tag::new(Duration::from_nanos(7), 1u64 << 40),
        clock: Some(PhysicalClock(11)),
        bank: Some(BankInfo(2)),
        deadline: Some(DeadlineInfo(10)),
    };
    let plan = build_with::<Controller>(&20, info)?;
    assert_eq!(
        plan.ordered().iter().map(|m| m.id()).collect::<Vec<_>>(),
        ["repeat", "reset", "start", "pause", "control"]
    );
    let m = plan.methods().collect::<Vec<_>>();
    assert_eq!(
        m[0].call(&mut Controller, &[("again", &Ticket(1))], &sink),
        Ok((OutputOutcome::NotReported, Err("full")))
    );
    assert_eq!(
        sink.0.take(),
        ["again+0=2", "output=1", "again+9=3", "Stop"]
    );
    let h = m[1].handler().unwrap();
    assert!(h.effect() && !m[1].effect());
    assert_eq!((&h.triggers(), h.mode()), (&m[1].triggers(), "active"));
    assert_eq!(
        h.args(),
        [("input".into(), Role::Read), ("output".into(), Role::Write)]
    );
    assert_eq!(
        m[1].args().iter().map(|x| x.1).collect::<Vec<_>>(),
        [Role::Tag, Role::Clock, Role::Bank, Role::Deadline]
    );
    m[1].call_with(&mut Controller, &[], &sink, info)?.1?;
    assert_eq!(
        h.call_with(&mut Controller, &[], &sink, info)?,
        (OutputOutcome::Direct(DirectOutcome::Failed), Ok(()))
    );
    for method in &m[2..] {
        method.call(&mut Controller, &[], &sink)?.1?;
    }
    assert_eq!(sink.0.take(), ["output=0", "Resetactive", "Historyidle"]);

    Ok(())
}

#[test]
fn configured_implementations_share_only_public_ports() -> Result<(), String> {
    use authoring_shared::gain::{Gain, Other};
    let a = build::<Gain>(&2)?;
    let b = build::<Other>(&3)?;
    assert_eq!(a.fields(), &b.fields()[..2]);
    assert_eq!(b.fields().len(), 3);
    assert!(!b.fields()[2].public);
    assert_eq!(
        b.fields()[2].kind,
        Kind::Timer {
            offset: 0,
            period: 3
        }
    );
    let mut first = Gain::initialize(2)?;
    let mut second = Other::initialize(3)?;
    assert_eq!(first.factor(), 2);
    let sink = Journal::default();
    let values: &[(&str, &dyn Any)] = &[("input", &1u32)];
    let method_a = a.methods().next().unwrap();
    let method_b = b.methods().next().unwrap();
    assert_eq!(
        method_a.call(&mut second, values, &sink),
        Err("wrong implementation")
    );
    method_a.call(&mut first, values, &sink)?.1?;
    method_b.call(&mut second, values, &sink)?.1?;
    assert_eq!(sink.0.take(), ["output=2", "output=3"]);
    Ok(())
}

#[test]
fn payload_keys_preserve_shape_across_type_aliases() {
    type Pair = (u32, u32);
    assert_eq!(Pair::KEY.as_str(), <(u32, u32)>::KEY.as_str());
    let keys = [
        Pair::KEY.as_str(),
        <[u32; 2]>::KEY.as_str(),
        <[u32; 3]>::KEY.as_str(),
        <Option<Pair>>::KEY.as_str(),
        <(Pair, u32)>::KEY.as_str(),
        <(u32, Pair)>::KEY.as_str(),
        <(u32, u32, u32)>::KEY.as_str(),
    ];
    for (i, key) in keys.iter().enumerate() {
        assert!(!keys[..i].contains(key), "duplicate composite key {key}");
    }
}

#[derive(Default, Interface)]
struct Lanes {
    fixed: [Output<u32>; 2],
    payload: Input<[u32; 2]>,
}
#[derive(Reactor)]
#[reactor(interface = Lanes)]
struct WriteLane;

#[reactions]
impl WriteLane {
    #[reaction(startup)]
    fn send(&self, mut fixed: Outputs<u32>) -> ReactionResult {
        fixed.set(1, 42)
    }
}

#[test]
fn standalone_callback_publishes_to_the_selected_bank_member() -> Result<(), String> {
    let plan = build::<WriteLane>(&())?;
    let sink = Journal::default();
    let method = plan.methods().next().unwrap();
    method.call(&mut WriteLane, &[], &sink)?.1?;
    assert_eq!(sink.0.take(), ["fixed[1]=42"]);
    Ok(())
}

invalid!(
    Overlap,
    Lanes,
    ["startup"],
    [
        Outputs::<u32>::arg("fixed", false),
        Out::<u32>::arg("fixed[1]", false)
    ]
);
invalid!(
    Outside,
    Lanes,
    ["startup"],
    [Out::<u32>::arg("fixed[2]", false)]
);
invalid!(
    Separate,
    Lanes,
    ["startup"],
    [
        Out::<u32>::arg("fixed[0]", false),
        Out::<u32>::arg("fixed[1]", false)
    ]
);

#[test]
fn bank_writes_share_one_set_of_lanes() {
    assert!(build::<Overlap>(&())
        .unwrap_err()
        .contains("conflicting writes"));
    assert!(build::<Outside>(&()).unwrap_err().contains("fixed[2]"));
    let plan = build::<Separate>(&()).unwrap();
    assert_eq!(plan.fields().len(), 3);
    let bank = plan.fields()[1].projection.as_ref().unwrap();
    assert_eq!(bank.base.as_ref(), "fixed");
    assert_eq!((bank.member.index(), bank.member.total()), (1, 2));
    assert!(plan.fields()[2].projection.is_none());
    assert_eq!(
        plan.fields()[2].payload,
        core::any::TypeId::of::<[u32; 2]>()
    );
}

#[test]
fn handwritten_callback_cannot_clear_an_ignored_failure() {
    struct Manual;
    impl Describe for Manual {
        type Declaration = Rename;
        fn describe<T>(emit: impl FnOnce(&[Signature<'_>]) -> T) -> T {
            Rename::describe(emit)
        }
    }
    impl ReactorImplementation for Manual {
        fn invoke(&mut self, _: MethodIndex, frame: &Frame<'_>) -> InvocationResult {
            let _ = frame.retain(Err("command capacity exceeded"));
            Ok(DirectOutcome::Committed.into())
        }
    }
    let plan = build::<Manual>(&()).unwrap();
    assert_eq!(
        plan.methods()
            .nth(2)
            .unwrap()
            .call(&mut Manual, &[], &Journal::default()),
        Ok((
            OutputOutcome::Direct(DirectOutcome::Committed),
            Err("command capacity exceeded")
        ))
    );
}
