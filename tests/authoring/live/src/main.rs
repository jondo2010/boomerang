use rx::prelude::*;
#[path = "../../shared/src/application.rs"]
pub mod application;

#[path = "../../shared/src/topology.rs"]
mod topology;
fn main() -> anyhow::Result<()> {
    let logical = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--fast-forward") => true,
        Some(other) => anyhow::bail!("unknown option {other}"),
    };
    let mut app = ApplicationBuilder::immediate("gains")?;
    topology::assemble(&mut app)?;
    let graph = app.finish()?;
    let run = if logical {
        graph.run_logical(None)?
    } else {
        graph.run()?
    };
    println!("{:?}", run.terminal);
    assert_eq!(run.terminal, rx::runtime::Terminal::Graceful);
    application::check_trace(logical);
    Ok(())
}
