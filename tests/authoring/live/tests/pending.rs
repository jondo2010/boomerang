use rx::TopologyBuilder;
#[path = "../../shared/src/pending.rs"]
mod pending;

#[test]
fn mode_local_work() -> anyhow::Result<()> {
    for history in [false, true] {
        let mut app = TopologyBuilder::new("pending")?;
        app.component::<pending::Pending>("main", history)?;
        let run = app
            .finish()?
            .run_logical(Some(core::time::Duration::from_nanos(10)))?;
        run.state::<pending::Pending>("main")
            .unwrap()
            .check(history);
    }
    Ok(())
}
