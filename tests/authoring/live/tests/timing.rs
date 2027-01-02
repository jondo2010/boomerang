use rx::{reactions, ApplicationBuilder};
#[path = "../../shared/src/timing.rs"]
mod timing;
fn application() -> anyhow::Result<ApplicationBuilder<rx::Immediate>> {
    ApplicationBuilder::immediate("timing")
}

#[test]
fn child_action_and_shutdown() -> anyhow::Result<()> {
    let mut app = application()?;
    app.register::<timing::Probe>("Probe")?;
    app.component::<timing::Parent>("main", ())?;
    let run = app
        .finish()?
        .run_logical(Some(std::time::Duration::from_secs(3)))?;
    run.state::<timing::Probe>("main/probe").unwrap().check();
    Ok(())
}

#[derive(rx::Reactor)]
struct MissingInput;

#[reactions]
impl MissingInput {
    #[init]
    fn new(_: ()) -> Self {
        panic!("initialized an incompatible child")
    }
}

#[test]
fn rejects_incompatible_child_before_initialization() -> anyhow::Result<()> {
    let mut app = application()?;
    // An implementation name alone cannot satisfy the selected Rust type.
    app.register::<MissingInput>("Probe")?;
    let error = app
        .component::<timing::Parent>("main", ())
        .expect_err("incompatible child");
    assert!(
        error
            .to_string()
            .contains("unregistered child implementation at main/probe"),
        "{error}"
    );
    assert!(app.ports("main").is_err());
    app.register::<timing::Probe>("ActualProbe")?;
    app.component::<timing::Parent>("main", ())?;
    Ok(())
}
