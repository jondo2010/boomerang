#[path = "../../shared/src/composite.rs"]
mod composite;

#[test]
fn delayed_bank_forwarding() -> anyhow::Result<()> {
    let mut app = rx::ApplicationBuilder::immediate("composite")?;
    composite::assemble(&mut app)?;
    let run = app.finish()?.run_logical(None)?;
    for name in ["sink_a", "sink_b"] {
        assert!(run.state::<composite::Sink>(name).unwrap().1);
    }
    Ok(())
}

#[path = "../../shared/src/lanes.rs"]
mod lanes;

/// The live adapter must preserve sparse member indices and distinguish bank and scalar outputs.
#[test]
fn sparse_bank_and_scalar_share_a_frame() -> anyhow::Result<()> {
    let mut app = rx::ApplicationBuilder::immediate("lanes")?;
    let source = app.component::<lanes::Source>("source", ())?;
    let sink = app.component::<lanes::Sink>("sink", ())?;
    for i in [0, 2] {
        app.connect(&source.ports.out[i], &sink.ports.input[i])?;
    }
    let run = app.finish()?.run_logical(None)?;
    assert!(run.state::<lanes::Sink>("sink").unwrap().0);
    assert!(run.state::<lanes::Source>("source").unwrap().0);
    Ok(())
}
