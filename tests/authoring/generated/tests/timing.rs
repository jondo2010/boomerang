use rx as api;
#[path = "../../shared/src/timing.rs"]
mod timing;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/timing.rs"));
}
fn execute() -> timing::Probe {
    let (end, states) = generated::run_with_timeout(
        generated::config(),
        Some(core::time::Duration::from_secs(3)),
    )
    .unwrap();
    assert_eq!(end, rx::runtime::Terminal::Graceful);
    states.instance_main_probe
}
#[test]
fn child_action_and_shutdown() {
    execute().check();
}
#[test]
fn inclusive_tick() {
    assert_eq!(execute().ticks, 4);
}
#[test]
fn shutdown_presence() {
    assert!(execute().shutdown.unwrap().1);
}
