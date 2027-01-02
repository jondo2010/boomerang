use anyhow::Result;
use boomerang::{prelude::Tag, replay::Mcap, Recording, RecordingBundle};
use clap::Parser;
use std::{path::PathBuf, sync::Arc, time::Duration};
use vision_tracker::{declare, scene, Command, Frame, ScenarioConfig, FRAME_PERIOD};

const COMMANDS: [(u64, Command); 5] = [
    (100, Command::Person),
    (750, Command::Delay),
    (1150, Command::Delay),
    (2300, Command::Person),
    (3700, Command::Quit),
];

/// Generate the tracker inputs without running the application.
#[derive(Parser)]
struct Options {
    /// Write the input scenario to this MCAP file.
    #[arg(long, value_name = "PATH")]
    output: PathBuf,
}

fn main() -> Result<()> {
    let options = Options::parse();
    let app = declare()?;
    let mut scenario = Recording::persistent()
        .capture(&app.streams.command)
        .capture(&app.streams.frame)
        .scenario(app.topology())?;

    let mut person = false;
    let mut image = Arc::new(scene(person));
    let mut captured = Duration::ZERO;
    let mut id = 1;
    for (ms, command) in COMMANDS {
        let at = Duration::from_millis(ms);
        while captured < at {
            let frame = Frame {
                id,
                captured,
                image: Arc::clone(&image),
            };
            scenario.deliver(&app.streams.frame, Tag::new(captured, 0), frame)?;
            captured += FRAME_PERIOD;
            id += 1;
        }
        scenario.deliver(&app.streams.command, Tag::new(at, 0), command)?;
        if command == Command::Person {
            person = !person;
            image = Arc::new(scene(person));
        }
    }

    let recording = scenario.finish(Tag::new(Duration::from_secs(4), 0))?;
    Mcap::write(
        &options.output,
        &RecordingBundle::new(
            ScenarioConfig {
                simulated_delay: Duration::from_millis(450),
                ..ScenarioConfig::interactive(None)
            },
            recording,
        ),
    )?;
    Ok(())
}
