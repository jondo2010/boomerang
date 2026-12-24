use rx as api;
#[path = "../../shared/src/repeated.rs"]
mod repeated;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/repeated.rs"));
}
#[path = "../../shared/src/diagnostics.rs"]
mod diagnostics;
#[test]
fn repeated_actions() {
    let (_, states) = diagnostics::capture(|| {
        generated::run_observed(generated::config(), boomerang_hosted::diagnostics()).unwrap()
    });
    repeated::check(&states.instance_main, &states.instance_main_sink);
}
