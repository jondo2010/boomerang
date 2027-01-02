//! Compile the shared topology at startup and run both reactors in one Enclave.
use boomerang_util::runner::Runner;
use deployment::components;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (_source, _sink, app) = components::assemble()?;
    if let Some(run) = Runner::from_cli().run(app.deployment())? {
        let state = run.state::<components::Source>("source").unwrap();
        println!("Next source value: {}", state.next);
    }
    Ok(())
}

#[test]
fn shared_source_stops_after_five_publications() -> Result<(), Box<dyn std::error::Error>> {
    let (_source, _sink, app) = components::assemble()?;
    let compiled = app.deployment().compile()?;
    let run = Runner::default().run_compiled(compiled)?;
    assert_eq!(run.terminal, boomerang::runtime::Terminal::Graceful);
    assert_eq!(run.state::<components::Source>("source").unwrap().next, 6);
    Ok(())
}
