//! A non-camera application uses the same CLI and delivery checks.
#![cfg(feature = "recorded-inputs")]
use boomerang::prelude::*;
use boomerang_util::runner::InputRunnerCli;
use clap::Parser;

#[derive(Reactor)]
#[interface(output: Output<u32>)]
#[reactor(config = bool)]
struct Source;

#[reactions]
impl Source {
    #[init]
    fn new(enabled: bool) -> Self {
        assert!(enabled, "replaced producer initialized");
        Self
    }

    #[reaction(startup)]
    fn send(&self, mut output: Out<u32>) -> ReactionResult {
        output.set(42)
    }
}

#[derive(Default, Interface)]
#[interface(contract = "test.sink", contract_version = 1)]
struct SinkPorts {
    input: Input<u32>,
}

#[derive(Default, Reactor)]
#[reactor(interface = SinkPorts)]
struct Sink(Vec<(Tag, u32)>);

#[reactions]
impl Sink {
    #[reaction]
    fn receive(&mut self, tag: Tag, input: &u32, stop: Stop) -> ReactionResult {
        self.0.push((tag, *input));
        stop.request()
    }
}

#[test]
fn recorded_input_preserves_the_delivery_without_opening_the_source() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("input.mcap");
    let mut builder = ApplicationBuilder::new("input")?;
    let source = builder.component::<Source>("source", true)?;
    let sink = builder.component::<Sink>("sink", ())?;
    builder.connections([connect(&source.ports.output, &sink.ports.input)])?;
    let stream = builder.record_delivery(&sink.ports.input)?;
    let app = builder.finish()?;
    for invalid in ["0", "2GB", "1.5MiB", "18446744073709551615GiB"] {
        assert!(InputRunnerCli::try_parse_from([
            "example",
            "--record",
            "out",
            "--record-limit",
            invalid
        ])
        .is_err());
    }
    for args in [
        vec![
            "--record",
            file.to_str().unwrap(),
            "--compression",
            "zstd",
            "--record-limit",
            "2GiB",
        ],
        vec!["--replay", file.to_str().unwrap()],
        vec!["--replay", file.to_str().unwrap(), "--profile", "sink"],
    ] {
        let flag = args[0];
        let cli = InputRunnerCli::try_parse_from(["example"].into_iter().chain(args))?;
        let mut inputs = app.inputs();
        inputs.delivery(&source, &stream)?;
        let mut profiles = boomerang::InputProfiles::new("default", inputs);
        profiles.isolated("sink", app.boundary([sink.id()])?)?;
        let session = cli.prepare_profiles(profiles, 7u32)?;
        let deployment = app
            .deployment()
            .bind::<Source>(&source, flag == "--record")?;
        let run = session.run(deployment)?.unwrap();
        assert_eq!(run.state::<Sink>("sink").unwrap().0, [(Tag::ZERO, 42)]);
    }
    Ok(())
}
