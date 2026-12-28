use rx as api;
#[path = "../../shared/src/composite.rs"]
pub mod composite;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/composite.rs"));
}

#[test]
fn delayed_bank_forwarding() {
    let (_, states) = generated::run_with_timeout(generated::config(), None).unwrap();
    assert!(states.instance_sink_a.1 && states.instance_sink_b.1);
}
