use rx as api;
#[path = "../../shared/src/pending.rs"]
mod pending;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/pending.rs"));
}

#[test]
fn mode_local_work() {
    for history in [false, true] {
        let mut config = generated::config();
        config.instance_main = history;
        let (end, states) =
            generated::run_with_timeout(config, Some(core::time::Duration::from_nanos(10)))
                .unwrap();
        assert_eq!(end, rx::runtime::Terminal::Graceful);
        states.instance_main.check(history);
    }
}
