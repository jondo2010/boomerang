//! Terminal keyboard and arrow display components.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use boomerang::prelude::*;

#[cfg(feature = "payload")]
#[path = "keyboard/input.rs"]
mod input;
#[cfg(feature = "payload")]
pub use input::KeyboardInput;

/// Keep the complete terminal event under one application-owned payload identity.
#[derive(Clone, Copy)]
pub struct Key(pub crossterm::event::KeyEvent);
impl PortPayload for Key {
    const KEY: SchemaKey = SchemaKey::new("snake/key-event/v1");
}

/// Forward native key events after the terminal enters raw mode.
pub mod keyboard {
    use super::Key;
    use boomerang::prelude::*;

    #[derive(Default, Interface)]
    pub struct Ports {
        pub key: Output<Key>,
        pub ready: Output<()>,
    }
    #[derive(Resources)]
    pub struct Events {
        key_press: Physical<Key>,
    }
    impl Default for Events {
        fn default() -> Self {
            Self {
                key_press: Physical::new(10_000_000),
            }
        }
    }

    #[derive(Reactor)]
    #[reactor(interface = Ports, resources = Events)]
    pub struct Keyboard;

    #[reactions]
    impl Keyboard {
        #[init]
        fn new(_: ()) -> Self {
            Self
        }

        #[reaction(startup)]
        fn start(&self, #[write(ready)] mut ready: Out<()>) -> ReactionResult {
            ready.set(())
        }

        #[reaction]
        fn forward(
            &self,
            #[trigger(key_press)] value: &Key,
            #[write(key)] mut key: Out<Key>,
        ) -> ReactionResult {
            key.set(*value)
        }
    }
}

/// Print the most recent arrow.
pub mod display {
    use super::Key;
    use boomerang::prelude::*;
    use crossterm::{
        cursor::MoveLeft,
        event::KeyCode,
        execute,
        terminal::{Clear, ClearType},
    };
    use std::io::Write;

    #[derive(Default, Interface)]
    pub struct Ports {
        pub key: Input<Key>,
    }

    #[derive(Reactor)]
    #[reactor(interface = Ports)]
    pub struct ArrowDisplay;

    #[reactions]
    impl ArrowDisplay {
        #[init]
        fn new(_: ()) -> Self {
            Self
        }

        #[reaction]
        fn display(&self, key: &Key) {
            let arrow = match key.0.code {
                KeyCode::Left => '←',
                KeyCode::Right => '→',
                KeyCode::Up => '↑',
                KeyCode::Down => '↓',
                _ => return,
            };
            let mut stdout = std::io::stdout();
            execute!(stdout, MoveLeft(1), Clear(ClearType::UntilNewLine)).unwrap();
            write!(stdout, "{arrow}").unwrap();
            stdout.flush().unwrap();
        }
    }
}

/// Reserve space for generated bounded queues on native worker stacks.
#[cfg(feature = "payload")]
pub struct SnakeLauncher;

#[cfg(feature = "payload")]
impl boomerang_hosted::WorkerLauncher for SnakeLauncher {
    fn launch(
        &self,
        name: String,
        worker: Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name(name)
            .stack_size(16 * 1024 * 1024)
            .spawn(worker)
    }
}
