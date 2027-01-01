use rx::ApplicationBuilder;
#[path = "../../shared/src/edges.rs"]
mod edges;
#[test]
fn overlapping_edges() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("edges")?;
    let source =
        app.component_with::<edges::Source>("source", rx::config_factory!(crate::edges::burst))?;
    let sink = app.component::<edges::Sink>("sink", ())?;
    assert!(app
        .connect_after(
            &source.ports.streams[1].out,
            &sink.ports.input,
            std::time::Duration::MAX
        )
        .is_err());
    app.connect_after(
        &source.ports.streams[1].out,
        &sink.ports.input,
        std::time::Duration::from_nanos(5),
    )?;
    let run = app.finish()?.run_logical(None)?;
    run.state::<edges::Sink>("sink").unwrap().check();
    Ok(())
}
