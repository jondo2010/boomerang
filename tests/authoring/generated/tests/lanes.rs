use rx as api;
#[path = "../../shared/src/lanes.rs"]
mod lanes;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/lanes.rs"));
}

#[test]
fn one_activation_preserves_sparse_members() {
    use rx::runtime::Terminal;
    let (end, states) = generated::run_with_timeout(generated::config(), None).unwrap();
    assert!(
        matches!(end, Terminal::Graceful | Terminal::Idle),
        "{end:?}"
    );
    assert!(states.instance_sink.0);
    assert!(states.instance_source.0);
    assert_eq!(states.instance_source_nodes_b0.0, 11);
    assert_eq!(states.instance_source_nodes_b1.0, 23);
}
