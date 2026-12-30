//! Check logical time, event presence and the shutdown boundary.
#![expect(
    dead_code,
    reason = "Included examples expose CLI entry points that tests bypass."
)]

#[path = "../examples/count.rs"]
mod count;

mod timeout {
    use super::count::*;
    use boomerang_util::runner::Runner;
    use core::time::Duration;

    #[test]
    fn timeout_tick_is_visible_at_shutdown() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(Duration::from_secs(3))
            .run(build()?)?;
        let state = run.state::<Count<i32>>("main").unwrap();
        assert!(!run.overwrote_present_output);
        assert_eq!(state.count, 4);
        assert_eq!(state.at_shutdown, Some((Duration::from_secs(3), 4)));
        Ok(())
    }
}

mod presence {
    include!("../examples/timer_is_present.rs");

    #[test]
    fn only_the_timer_due_at_shutdown_is_present() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(Duration::from_secs(1))
            .run(build()?)?;
        let state = run.state::<Main>("main").unwrap();
        assert!(state.started);
        assert_eq!(state.ticks, [21, 30]);
        assert_eq!(state.shutdown, Some((Duration::from_secs(1), true, false)));
        Ok(())
    }
}

mod actions {
    include!("../examples/action_is_present.rs");

    #[test]
    fn startup_sees_absence_before_the_first_delivery() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        let state = run.state::<ActionIsPresent>("main").unwrap();
        assert!(state.success && state.stopped);
        Ok(())
    }
}

#[path = "../examples/microsteps.rs"]
mod microsteps;

mod tags {
    use super::microsteps::*;
    use boomerang::prelude::Tag;
    use boomerang_util::runner::Runner;
    use core::time::Duration;

    #[test]
    fn an_immediate_action_clears_the_previous_input() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        let destination = run.state::<Destination>("main/d").unwrap();
        assert_eq!(
            destination.0,
            [
                (Tag::ZERO, InputName::X),
                (Tag::new(Duration::ZERO, 1), InputName::Y),
            ]
        );
        Ok(())
    }
}

mod delays {
    include!("../examples/generic_after.rs");

    #[test]
    fn action_and_connection_delays_accumulate() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        assert_eq!(run.state::<Sink>("sink").unwrap().0.len(), 1);
        Ok(())
    }
}

mod periodic_delivery {
    include!("../examples/after.rs");

    #[test]
    fn delayed_connection_preserves_periodic_deliveries() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(Duration::from_secs(3))
            .run(build()?)?;
        assert_eq!(run.state::<Sink>("sink").unwrap().0.len(), 3);
        Ok(())
    }
}

mod clock {
    include!("../examples/slowing_clock.rs");

    #[test]
    fn minimum_delay_applies_to_every_reschedule() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(Duration::from_secs(1))
            .run(build()?)?;
        assert_eq!(
            run.state::<SlowingClock>("main").unwrap().expected,
            1_500_000_000
        );
        Ok(())
    }
}

mod shutdown {
    include!("../examples/starve.rs");

    #[test]
    fn shutdown_runs_at_the_next_microstep_without_restarting() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        let state = run.state::<Main>("main").unwrap();
        assert_eq!(state.0, 2);
        assert_eq!(state.1, Some(Tag::new(Duration::from_secs(1), 1)));
        Ok(())
    }
}

#[test]
#[should_panic(expected = "timer duration exceeds u64 nanoseconds")]
fn timer_rejects_an_offset_that_wraps_to_zero() {
    use boomerang::prelude::Timer;
    use core::time::Duration;
    let limit = Duration::from_nanos(u64::MAX);
    Timer::after_every(limit + Duration::from_nanos(1), Duration::from_secs(1));
}
