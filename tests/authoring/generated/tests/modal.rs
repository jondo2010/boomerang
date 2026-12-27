use rx as api;
#[path = "../../shared/src/modal.rs"]
mod modal;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/modal.rs"));
}

#[test]
fn reset_returns_to_initial_mode() {
    use rx::runtime::Terminal;
    let (end, states) = generated::run_with_timeout(generated::config(), None).unwrap();
    assert!(matches!(end, Terminal::Graceful), "{end:?}");
    states.instance_main.check();
}

#[allow(dead_code)]
mod explicit {
    include!(concat!(env!("OUT_DIR"), "/manual.rs"));
}

#[derive(Default)]
struct Manual(Vec<String>);

impl rx::Describe for Manual {
    type Declaration = modal::ModalBasic;
    fn describe<T>(emit: impl FnOnce(&[rx::Signature<'_>]) -> T) -> T {
        modal::ModalBasic::describe(emit)
    }
}

impl rx::ReactorImplementation for Manual {
    fn invoke(&mut self, id: &str, _: &rx::Frame<'_>) -> rx::InvocationResult {
        self.0.push(id.to_owned());
        Ok(().into())
    }
}

#[test]
fn explicit_target_accepts_a_handwritten_implementation() {
    let (_, states) = explicit::run_with_timeout(explicit::config(), None).unwrap();
    assert_eq!(states.instance_main.0, ["start", "shutdown"]);
}
