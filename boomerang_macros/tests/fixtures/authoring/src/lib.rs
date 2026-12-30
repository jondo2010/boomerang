#![allow(dead_code)]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

struct Out;

#[derive(rx::Reactor)]
struct State;

#[rx::reactions]
impl State {
    #[reaction(startup)]
    fn valid(&self) {}

    #[init(fallible)]
    fn construct(_: ()) -> Result<Self, rx::Error> {
        Ok(Self)
    }
}

// Only the target provides this state and device.
#[derive(rx::Reactor)]
struct DeviceDeclaration;

#[rx::reaction_metadata(DeviceDeclaration)]
impl Device {
    #[reaction(startup)]
    fn start(&mut self) {
        self.device.start();
    }
}

#[cfg(feature = "unrelated-type")]
#[derive(rx::Reactor)]
struct UnrelatedType;

#[cfg(feature = "unrelated-type")]
#[rx::reactions]
impl UnrelatedType {
    #[reaction]
    fn unrelated(&self, _: Out) {}
}

#[cfg(feature = "bad-return")]
#[derive(rx::Reactor)]
struct BadReturn;

#[cfg(feature = "bad-return")]
#[rx::reactions]
impl BadReturn {
    #[reaction]
    fn unsupported(&self) -> i32 {
        0
    }
}

#[cfg(feature = "bad-effect")]
#[derive(rx::Reactor)]
struct BadEffect;

#[cfg(feature = "bad-effect")]
#[rx::reactions]
impl BadEffect {
    #[reaction]
    #[effect]
    fn incomplete(&self) -> bool { false }
}

#[cfg(feature = "escape")]
#[derive(rx::Reactor)]
struct Escape;

#[cfg(feature = "escape")]
#[rx::reactions]
impl Escape {
    #[reaction]
    fn retain(&self, value: &u32) {
        fn keep(_: &'static u32) {}
        keep(value);
    }
}

#[cfg(feature = "transfer")]
#[derive(rx::Reactor)]
struct Transfer;

#[cfg(feature = "transfer")]
#[rx::reactions]
impl Transfer {
    #[reaction]
    fn transfer(&self, out: rx::Out<u32>) {
        std::thread::spawn(move || drop(out));
    }
}

#[cfg(feature = "conflicting")]
#[derive(rx::Reactor)]
struct Conflicting;

#[cfg(feature = "conflicting")]
#[rx::reactions]
impl Conflicting {
    #[reaction]
    fn ambiguous(
        &self,
        #[trigger(a)]
        #[read(b)]
        _: &u32,
    ) {
    }
}

#[cfg(feature = "missing-handler")]
#[derive(rx::Reactor)]
struct MissingHandler;

#[cfg(feature = "missing-handler")]
#[rx::reactions]
impl MissingHandler {
    #[reaction]
    #[deadline(limit, missing)]
    fn late(&self) {}
}

#[cfg(feature = "invalid-path")]
#[derive(rx::Reactor)]
struct InvalidPath;

#[cfg(feature = "invalid-path")]
#[rx::reactions]
impl InvalidPath {
    #[reaction]
    fn path(&self, #[trigger(a + b)] _: &u32) {}
}

#[cfg(feature = "invalid-init")]
#[derive(rx::Reactor)]
struct InvalidInit;

#[cfg(feature = "invalid-init")]
#[rx::reactions]
impl InvalidInit {
    #[init]
    fn build() -> Self {
        Self
    }
}

#[cfg(feature = "duplicate")]
#[derive(rx::Reactor)]
struct Duplicate;

#[cfg(feature = "duplicate")]
#[rx::reactions]
impl Duplicate {
    #[reaction]
    #[priority(1)]
    #[priority(2)]
    fn priority(&self) {}
}

#[cfg(feature = "owned-self")]
#[derive(rx::Reactor)]
struct OwnedSelf;

#[cfg(feature = "owned-self")]
#[rx::reactions]
impl OwnedSelf {
    #[reaction]
    fn owned(self) {}
}

#[cfg(feature = "multiple-errors")]
#[derive(rx::Reactor)]
struct MultipleErrors;

#[cfg(feature = "multiple-errors")]
#[rx::reactions]
impl MultipleErrors {
    #[reaction]
    fn first(self) {}

    #[reaction]
    fn second(&self, #[read(a[i])] _: &u32) {}
}

type Alias<T> = rx::Output<T>;
#[derive(Default, rx::Interface)]
struct Ports {
    input: rx::Input<u32>,
    first: Alias<u32>,
    second: Alias<(u32, u32)>,
}

#[derive(rx::Reactor)]
#[reactor(interface=Ports)]
struct Explicit;
#[rx::reactions]
impl Explicit {
    #[reaction]
    fn valid(&self, _: &u32, #[write(second)] _: rx::Out<(u32, u32)>) {}
}

#[cfg(feature = "static-errors")]
#[derive(rx::Reactor)]
#[reactor(interface=Ports)]
struct InvalidBindings;
#[cfg(feature = "static-errors")]
#[rx::reactions]
impl InvalidBindings {
    #[reaction(startup)]
    fn ambiguous(&self, _: rx::Out<u32>) {}
    #[reaction(startup)]
    fn typo(&self, #[write(absent)] _: rx::Out<u32>) {}
    #[reaction(startup)]
    fn direction(&self, #[write(input)] _: rx::Out<u32>) {}
    #[reaction]
    fn payload(&self, #[trigger(input)] _: &bool) {}
    #[reaction]
    fn inactive(&self, #[read(input)] _: Option<&u32>) {}
    #[reaction(unknown)]
    fn bad_trigger(&self) {}
}

#[cfg(feature = "static-errors")]
struct NoSchema;
#[cfg(feature = "static-errors")]
#[derive(Default, rx::Interface)]
struct BadPayload {
    unsupported: rx::Output<NoSchema>,
}

#[cfg(feature = "static-errors")]
#[derive(rx::Reactor)]
#[reactor(interface=Ports)]
struct Metadata;
#[cfg(feature = "static-errors")]
#[rx::reaction_metadata(Metadata)]
impl TargetOnly {
    #[reaction]
    fn wrong_input(&self, _: &i32) {}
}

#[derive(Default, rx::Interface)]
struct Lanes {
    inputs: [rx::Input<u32>; 2],
}
#[derive(rx::Reactor)]
#[reactor(interface=Lanes)]
struct Indexed;
#[rx::reactions]
impl Indexed {
    #[reaction]
    fn lane(&self, #[trigger(inputs[1])] _: &u32) {}
    #[reaction(inputs)]
    fn group(&self, #[read(inputs)] _: rx::Inputs<u32>) {}
}

#[cfg(feature = "static-errors")]
mod modes {
    #[derive(Default)]
    enum Local {
        #[default]
        Ready,
    }
    #[derive(Default)]
    enum Foreign {
        #[default]
        Ready,
    }
    impl rx::Mode for Local {
        fn name(self) -> &'static str {
            "ready"
        }
    }
    impl rx::Mode for Foreign {
        fn name(self) -> &'static str {
            "ready"
        }
    }

    #[derive(Default, rx::Resources)]
    struct Resources {
        modes: rx::Modes<Local>,
    }

    #[derive(rx::Reactor)]
    #[reactor(resources=Resources)]
    struct Machine;
    #[rx::reactions]
    impl Machine {
        #[reaction(startup)]
        fn wrong_group(&self, #[reset(Foreign::Ready)] _: rx::Transition) {}
    }
}

// A handwritten initializer can override a unit-configured state's default.
#[derive(Default, rx::Reactor)]
struct Manual;

#[rx::reactions]
#[init(manual)]
impl Manual {}

impl rx::Initialize for Manual {
    fn initialize(_: ()) -> Result<Self, rx::Error> {
        Ok(Self)
    }
}

#[cfg(feature = "static-errors")]
mod inline_defaults {
    #[derive(rx::Reactor)]
    #[reactor(config = u32)]
    struct Gain;
    #[rx::reactions]
    impl Gain {}

    #[derive(rx::Reactor)]
    #[children(scale: Gain)]
    #[resources(start: rx::Once)]
    struct MissingInitializers;

    #[derive(rx::Reactor)]
    #[reactor(interface = ())]
    #[interface(input: rx::Input<u32>)]
    struct ConflictingInterface;
}
