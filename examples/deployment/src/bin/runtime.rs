//! Compile the shared topology at startup and run both reactors in one Enclave.
use boomerang_util::runner::Runner;
use deployment::components;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (_source, _sink, app) = components::assemble()?;
    let compiled = app.deployment().compile()?;
    Runner::from_cli().dispatch_compiled(compiled, |runner, compiled| {
        let run = runner.run_compiled(compiled)?;
        let state = run.state::<components::Source>("source").unwrap();
        println!("Next source value: {}", state.next);
        Ok(())
    })?;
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
