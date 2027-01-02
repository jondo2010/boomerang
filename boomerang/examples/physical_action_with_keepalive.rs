use boomerang::prelude::*;
use boomerang_util::runner::Runner;

use std::{sync::mpsc, time::Duration};

#[derive(Resources, Default)]
struct Events {
    act: Physical<u32>,
}
type Ready = mpsc::Sender<()>;
#[derive(Reactor)]
#[reactor(config = Ready)]
struct Starter(Ready);
#[reactions]
impl Starter {
    #[init]
    fn new(ready: Ready) -> Self {
        Self(ready)
    }
    #[reaction(startup)]
    fn start(&self) {
        self.0.send(()).unwrap();
    }
}

#[derive(Default, Reactor)]
#[reactor(resources = Events)]
struct Main {
    success: bool,
}

#[reactions]
impl Main {
    #[reaction]
    fn receive(&mut self, #[trigger(act)] value: &u32, tag: Tag, stop: Stop) -> ReactionResult {
        assert_eq!(*value, 434);
        assert!(tag.offset() >= Duration::from_millis(20));
        self.success = true;
        stop.request()
    }
}

fn main() -> anyhow::Result<()> {
    let (ready, start) = mpsc::channel();
    let mut app = ApplicationBuilder::immediate("physical_action_with_keepalive")?;
    app.component::<Main>("main", ())?;
    app.component::<Starter>("starter", ready)?;
    let mut graph = app.finish()?;
    let tx = graph.physical_input::<u32>("main", "act")?;
    // Finish compilation before the sender starts its startup watchdog.
    Runner::from_cli().dispatch_compiled(graph.compile()?, |runner, compiled| {
        let worker = std::thread::spawn(move || {
            let watchdog = if cfg!(miri) { 60 } else { 2 };
            if start.recv_timeout(Duration::from_secs(watchdog)).is_err() {
                return Err(434);
            }
            std::thread::sleep(Duration::from_millis(20));
            tx.send(434)
        });

        let result = runner.run_compiled(compiled);
        let _ = worker.join().expect("input thread panicked");
        let run = result?;
        println!(
            "Received input: {}",
            run.state::<Main>("main").unwrap().success
        );
        Ok(())
    })
}
