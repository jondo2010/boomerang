//! Interchangeable keyboard and scripted command sources.
use crate::{controls::Command, worker::Worker};
use boomerang::prelude::*;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use std::{io::IsTerminal, sync::mpsc, time::Duration};

#[derive(Default, Interface)]
pub struct SourcePorts {
    pub command: Output<Command>,
}

#[derive(Default, Resources)]
pub struct Keys {
    key: Physical<Command>,
    failed: Physical<()>,
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Keys, config = bool)]
pub struct Keyboard {
    _worker: Worker,
}

#[reactions]
impl Keyboard {
    #[init]
    fn new(
        synthetic: bool,
        #[sender(key)] keys: PhysicalSender<Command>,
        #[sender(failed)] failed: PhysicalSender<()>,
    ) -> Self {
        let (stop, done) = mpsc::channel();
        let worker = Worker::start(
            move || drop(stop),
            move || match read_keys(&keys, done, synthetic) {
                Ok(()) => {
                    let _ = keys.send(Command::Quit);
                }
                Err(error) => {
                    eprintln!("Keyboard failed: {error}");
                    let _ = failed.send(());
                }
            },
        );
        Self { _worker: worker }
    }

    #[reaction]
    fn fail(&self, #[trigger(failed)] _: &()) -> ReactionResult {
        Err("keyboard input failed")
    }

    #[reaction]
    fn forward(&self, #[trigger(key)] key: &Command, mut command: Out<Command>) -> ReactionResult {
        command.set(*key)
    }
}

#[derive(Default, Resources)]
pub struct Scenario {
    event: Logical<Command>,
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Scenario)]
pub struct Script;

#[reactions]
impl Script {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }

    #[reaction(startup)]
    fn start(&self, mut event: Schedule<Command>) -> ReactionResult {
        use Command::*;
        for (ms, command) in [
            (100, Person),
            (750, Delay),
            (1150, Delay),
            (2300, Person),
            (3700, Quit),
        ] {
            event.after(ms * 1_000_000, command)?;
        }
        Ok(())
    }

    #[reaction]
    fn forward(
        &self,
        #[trigger(event)] event: &Command,
        mut command: Out<Command>,
    ) -> ReactionResult {
        command.set(*event)
    }
}

struct Terminal;

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

fn read_keys(
    keys: &PhysicalSender<Command>,
    done: mpsc::Receiver<()>,
    synthetic: bool,
) -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() {
        let _ = done.recv();
        return Ok(());
    }
    terminal::enable_raw_mode()?;
    let _terminal = Terminal;
    eprintln!(
        "{} | d: delay | q: quit\r",
        if synthetic {
            "Synthetic camera | p: person"
        } else {
            "Live camera"
        }
    );
    while matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        if !event::poll(Duration::from_millis(30))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let command = match key.code {
            KeyCode::Char('p') if synthetic => Command::Person,
            KeyCode::Char('d') => Command::Delay,
            KeyCode::Char('q') | KeyCode::Esc => break,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            _ => continue,
        };
        if keys.send(command).is_err() {
            break;
        }
    }
    Ok(())
}
