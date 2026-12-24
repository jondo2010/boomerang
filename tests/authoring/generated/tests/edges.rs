use rx as api;
#[path = "../../shared/src/edges.rs"]
mod edges;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/edges.rs"));
}
#[test]
fn overlapping_edges() {
    let (_, states) = generated::run_with_timeout(generated::config(), None).unwrap();
    states.instance_sink.check();
}

#[test]
fn callback_error_reaches_caller() {
    let mut config = generated::config();
    config.instance_source.first = 0;
    assert_eq!(generated::run(config), Err("empty sample"));
}
