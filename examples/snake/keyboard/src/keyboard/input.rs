//! Terminal mode and worker thread for the keyboard physical action.

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

#[derive(Default)]
pub struct KeyboardInput {
    raw_terminal: bool,
    stop_requested: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl KeyboardInput {
    /// Enable raw mode before the deployment starts. Retry backpressure until cancellation.
    pub fn start(
        mut submit: impl FnMut(KeyEvent) -> bool + Send + 'static,
        mut shutdown: impl FnMut() -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut input = Self {
            raw_terminal: true,
            stop_requested: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        let stop_requested = input.stop_requested.clone();
        input.thread = Some(
            std::thread::Builder::new()
                .name("keyboard-input".into())
                .spawn(move || {
                    let result = (|| -> std::io::Result<()> {
                        while !stop_requested.load(Ordering::Relaxed) {
                            if !event::poll(Duration::from_millis(50))? {
                                continue;
                            }
                            let Event::Key(key) = event::read()? else {
                                continue;
                            };
                            if key.kind == KeyEventKind::Release {
                                continue;
                            }
                            match (key.code, key.modifiers) {
                                (KeyCode::Char('c'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    retry(&stop_requested, &mut shutdown);
                                    break;
                                }
                                (
                                    KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down,
                                    _,
                                ) if !retry(&stop_requested, || submit(key)) => break,
                                _ => {}
                            }
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        tracing::error!(%error, "keyboard input failed");
                        retry(&stop_requested, &mut shutdown);
                    }
                })?,
        );
        Ok(input)
    }

    pub fn stop(&mut self) {
        self.stop_requested.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.raw_terminal {
            let _ = terminal::disable_raw_mode();
            self.raw_terminal = false;
        }
    }
}

/// Retry a key or shutdown request until the worker accepts it or the application stops.
fn retry(stop: &AtomicBool, mut attempt: impl FnMut() -> bool) -> bool {
    while !stop.load(Ordering::Acquire) {
        if attempt() {
            return true;
        }
        std::thread::park_timeout(Duration::from_millis(1));
    }
    false
}

impl Drop for KeyboardInput {
    fn drop(&mut self) {
        self.stop();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn cancel<T: Copy + Send + 'static>(value: T) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        assert!(tx.try_send(value).is_ok());
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (full, waiting) = std::sync::mpsc::sync_channel(1);
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let sent = retry(&flag, || match tx.try_send(value) {
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    let _ = full.try_send(());
                    false
                }
                _ => true,
            });
            done.send(sent).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(1)).unwrap();
        stop.store(true, Ordering::Release);
        let observed = result.recv_timeout(Duration::from_secs(1));
        drop(rx);
        worker.join().unwrap();
        assert_eq!(observed, Ok(false));
    }
    #[test]
    fn stopping_input_cancels_shutdown_to_a_full_scheduler_mailbox() {
        cancel(());
    }
    #[test]
    fn stopping_input_cancels_a_typed_send_to_a_full_scheduler_mailbox() {
        cancel(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    }
}
