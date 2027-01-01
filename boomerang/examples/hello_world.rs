//! # Hello world
//!
//! Print a message at startup and another at shutdown.
//!
//! ## How it works
//!
//! The startup reaction runs at logical time zero. The shutdown reaction checks that startup
//! ran exactly once.
//!
//! ## What to expect
//!
//! `Hello World.` appears first. The shutdown reaction prints `Shutdown invoked.` before the
//! application reports its final state.

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Default, Reactor)]
struct HelloWorld2 {
    success: bool,
    stopped: bool,
}

#[reactions]
impl HelloWorld2 {
    #[reaction(startup)]
    fn start(&mut self, tag: Tag) {
        assert_eq!(tag, Tag::ZERO);
        assert!(!self.success && !self.stopped);
        println!("Hello World.");
        self.success = true;
    }
    #[reaction(shutdown)]
    fn shutdown(&mut self) {
        assert!(
            self.success,
            "The startup reaction should have set the state to true."
        );
        println!("Shutdown invoked.");
        self.success = false;
        self.stopped = true;
    }
}

#[derive(Resources)]
struct Children {
    _a: Child<HelloWorld2>,
}

#[derive(Default)]
struct HelloWorld;
impl Reactor for HelloWorld {
    type Config = ();
    type Resources = Children;
    type Interface = ();
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            _a: Child::new(())?,
        })
    }
}

#[reactions]
impl HelloWorld {}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("hello_world")?;
    app.component::<HelloWorld>("main", ())?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        println!("Application stopped with {:?}", run.terminal);
        Ok(())
    })
}
