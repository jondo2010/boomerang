use rx::{
    reactions, ApplicationBuilder, Logical, ReactionResult, Reactor, Resources, Schedule, Stop,
};
use std::time::Duration;

#[derive(Default, Resources)]
struct Actions {
    tick: Logical<u32>,
}
#[derive(Reactor)]
#[reactor(resources=Actions,config=bool)]
struct Horizon {
    explicit: bool,
    values: Vec<u32>,
}
#[reactions]
impl Horizon {
    #[init]
    fn new(explicit: bool) -> Self {
        Self {
            explicit,
            values: Vec::new(),
        }
    }
    #[reaction(startup)]
    fn start(&self, #[schedule(tick)] mut tick: Schedule<u32>, stop: Stop) -> ReactionResult {
        tick.after(10, 1)?;
        if self.explicit {
            stop.request()?;
        }
        Ok(())
    }
    #[reaction]
    fn receive(
        &mut self,
        #[trigger(tick)] value: &u32,
        #[schedule(tick)] mut tick: Schedule<u32>,
    ) -> ReactionResult {
        self.values.push(*value);
        if *value == 1 {
            tick.now(2)?;
        }
        Ok(())
    }
}
#[test]
fn timeout_excludes_later_microsteps_and_yields_to_earlier_stop() -> anyhow::Result<()> {
    for (explicit, expected) in [(false, vec![1]), (true, vec![])] {
        let mut app = ApplicationBuilder::immediate("horizon")?;
        app.component::<Horizon>("main", explicit)?;
        let run = app.finish()?.run_logical(Some(Duration::from_nanos(10)))?;
        assert_eq!(run.state::<Horizon>("main").unwrap().values, expected);
    }
    Ok(())
}
