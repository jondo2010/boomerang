#[path = "../../shared/src/diagnostics.rs"]
mod diagnostics;
#[path = "../../shared/src/repeated.rs"]
mod repeated;
#[test]
fn repeated_actions() -> anyhow::Result<()> {
    let mut app = rx::ApplicationBuilder::immediate("repeat")?;
    let handle = app.component::<repeated::Source>("main", ())?;
    let graph = app.finish()?;
    let (schedule, first) = graph.compile()?.into_parts();
    let options = rx::RunOptions {
        pacing: rx::runtime::Pacing::Logical,
        ..Default::default()
    };
    let mut run = diagnostics::capture(|| schedule.run(first, options))?;
    repeated::check(run.state("main").unwrap(), run.state("main/sink").unwrap());
    let mut other = rx::ApplicationBuilder::immediate("repeat")?;
    let foreign = other.component::<repeated::Source>("main", ())?;
    assert!(run.take_state::<repeated::Source>(&foreign).is_none());
    assert!(run.take_state::<repeated::Receiver>(&handle).is_none());
    assert!(run.take_state::<repeated::Source>(&handle).is_some());
    assert!(run.take_state::<repeated::Source>(&handle).is_none());
    let mut second = schedule.run(other.finish()?.into_configuration()?, options)?;
    assert!(second.take_state::<repeated::Source>(&foreign).is_some());
    Ok(())
}
