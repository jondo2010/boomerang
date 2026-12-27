#[path = "../../shared/src/composite.rs"]
mod composite;

#[test]
fn delayed_bank_forwarding() -> anyhow::Result<()> {
    let mut app = rx::TopologyBuilder::new("composite")?;
    composite::assemble(&mut app)?;
    let run = app.finish()?.run_logical(None)?;
    for name in ["sink_a", "sink_b"] {
        assert!(run.state::<composite::Sink>(name).unwrap().1);
    }
    Ok(())
}
