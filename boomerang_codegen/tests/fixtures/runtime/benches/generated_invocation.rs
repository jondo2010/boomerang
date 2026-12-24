//! Measure the real generated binding, including payload and report transfer.
//! Scheduler selection, completion, and application setup remain outside this measurement.
use criterion::{criterion_group, criterion_main, Criterion};
include!("../tests/support/invocation.rs");

/// The benchmark uses the same generated application as the process fixture.
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
    use runtime::execution::{
        driver::Bindings,
        invocation::{Command, Invocation},
    };

    include!("../tests/support/invocation_setup.rs");

    /// One retained scheduler ticket supplies the real invocation tag and epoch.
    pub struct Session {
        /// Scheduler owner supplies invocation inputs.
        machine:
            runtime::sched::machine::Machine<'static, Storage, runtime::sched::effects::NoDeferred>,
        /// Concrete state and payload owner.
        bindings: ApplicationBindings,
        /// Retained ticket; the benchmark measures binding execution independently from completion.
        ticket: Invocation,
        /// Runtime-selected authored startup reactions for both reactor instances.
        selected: [ReactionIndex; 2],
    }
    impl Default for Session {
        fn default() -> Self {
            super::INITIALIZERS.store(0, super::Ordering::Relaxed);
            let (mut machine, mut gate, bindings) = invocation_fixture();
            let image = machine.image().enclave();
            let mut selected = [None; 2];
            for (key, reaction) in image.reactions().iter() {
                if image
                    .required_binding_id(reaction.binding())
                    .as_str()
                    .ends_with("/start")
                {
                    selected[reaction.reactor().as_u32() as usize] = Some(key);
                }
            }
            let ticket = loop {
                if let runtime::sched::machine::Transition::Dispatch(ticket) =
                    machine.advance(&mut gate).unwrap()
                {
                    break ticket;
                }
            };
            Self {
                machine,
                bindings,
                ticket,
                selected: selected.map(Option::unwrap),
            }
        }
    }
    impl Session {
        /// Invoke opaque generated dispatch and consume every observable command and payload.
        #[inline(never)]
        pub fn invoke(&mut self, instance: usize) -> usize {
            let selected = super::black_box(self.selected[instance]);
            let outcome = super::black_box(&mut self.bindings).invoke(
                selected,
                super::black_box(&mut self.ticket).into(),
                super::black_box(&self.machine),
            );
            assert!(!outcome.failed);
            let storage = &mut self.bindings.storage;
            let commands = storage.commands.commands();
            let mut count = 0;
            for command in commands.iter_mut().filter_map(Option::take) {
                let payload = match super::black_box(command) {
                    Command::Schedule { payload, .. } => payload,
                    Command::SetPort { payload, .. } => Some(payload),
                    Command::Mode(_) | Command::Stop(_) => None,
                };
                if let Some(payload) = payload {
                    super::black_box(storage.pool.take(payload).unwrap());
                }
                count += 1;
            }
            count
        }
    }
}

/// Exercise both mixed output transfer and the callback without output commands.
fn generated_invocation(c: &mut Criterion) {
    for (name, instance, expected) in [
        ("generated/mixed-three-commands", 0, 3),
        ("generated/no-commands", 1, 0),
    ] {
        let mut session = generated::Session::default();
        assert_eq!(session.invoke(instance), expected);
        c.bench_function(name, |b| {
            b.iter(|| black_box(session.invoke(black_box(instance))))
        });
    }
}

criterion_group!(benches, generated_invocation);
criterion_main!(benches);
