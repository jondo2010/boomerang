use rx as api;
#[path = "../../shared/src/application.rs"]
pub mod application;
mod generated {
    include!(concat!(env!("OUT_DIR"), "/schedule.rs"));
}
fn main() -> anyhow::Result<()> {
    let end = generated::run(generated::config()).map_err(anyhow::Error::msg)?;
    println!("{end:?}");
    assert_eq!(end, rx::runtime::Terminal::Graceful);
    application::check_trace(true);
    Ok(())
}
#[test]
fn rejects_target_timing_drift_before_initialization() {
    let mut config = generated::config();
    config.instance_source += 1;
    assert_eq!(generated::run(config), Err("incompatible target fields"));
    assert_eq!(
        application::INITIALIZERS.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}
