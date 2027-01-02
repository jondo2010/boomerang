use rx::reactions;
#[path = "../../shared/src/deadlines.rs"]
mod deadlines;
#[test]
fn native_miss_selects_only_handler() -> anyhow::Result<()> {
    let mut app = rx::ApplicationBuilder::immediate("deadline")?;
    app.component::<deadlines::Timed>("main", ())?;
    let run = app.finish()?.run()?;
    let state = run.state::<deadlines::Timed>("main").unwrap();
    assert_eq!((state.0, state.1, state.2), (0, 1, 0));
    Ok(())
}

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
type Calls = Arc<AtomicUsize>;
#[derive(rx::Reactor)]
#[reactor(config=Calls)]
struct Output(Calls);
#[reactions]
impl Output {
    #[init]
    fn new(calls: Calls) -> Self {
        calls.fetch_add(1, Ordering::SeqCst);
        Self(calls)
    }
    #[reaction(startup)]
    #[effect]
    fn apply(&self) -> rx::DirectOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        rx::DirectOutcome::Failed
    }
    #[reaction(shutdown)]
    fn finish(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[test]
fn reject_fast_forward_and_retain_effect_failure() -> anyhow::Result<()> {
    for logical in [true, false] {
        let calls = Calls::default();
        let mut app = rx::ApplicationBuilder::immediate("output")?;
        app.component::<Output>("device", calls.clone())?;
        let graph = app.finish()?;
        let result = if logical {
            graph.run_logical(None)
        } else {
            graph.run()
        };
        let error = result.err().expect("unmapped or failed physical effect");
        if !logical {
            assert_eq!(
                error.downcast_ref::<rx::runtime::ExecutionError>(),
                Some(&rx::runtime::ExecutionError::Effect)
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), if logical { 0 } else { 2 });
    }
    Ok(())
}
