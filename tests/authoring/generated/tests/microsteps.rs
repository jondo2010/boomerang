use rx as api;
#[path = "../../shared/src/microsteps.rs"]
mod microsteps;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/microsteps.rs"));
}

#[test]
fn zero_delay_separates_child_inputs() {
    use rx::runtime::Terminal;
    let (end, states) = generated::run_with_timeout(generated::config(), None).unwrap();
    assert!(
        matches!(end, Terminal::Graceful | Terminal::Idle),
        "{end:?}"
    );
    states.instance_main_d.check();
}
