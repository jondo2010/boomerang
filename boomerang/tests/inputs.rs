//! Check live initialization and physical event delivery.
#![expect(
    dead_code,
    reason = "Included examples expose CLI entry points that tests bypass."
)]

mod initialization {
    include!("../examples/input_initialization.rs");

    use boomerang::runtime::ExecutionError;
    #[test]
    fn initializer_is_live_before_startup_and_supplied_state_stays_supported() -> anyhow::Result<()>
    {
        let count = Arc::new(AtomicUsize::new(0));
        for supplied in [false, true] {
            let run = Runner::default()
                .with_timeout(if supplied {
                    Duration::from_millis(2)
                } else {
                    Duration::from_secs(1)
                })
                .run(build(supplied, count.clone())?)?;
            let state = run.state::<InputState>("main").unwrap();
            assert!(state.started);
            assert_eq!(state.received, if supplied { [7] } else { [42] });
            assert_eq!(count.load(Ordering::SeqCst), 1);
        }
        Ok(())
    }
    #[test]
    fn missing_initial_value_cancels_before_startup() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("cancel")?;
        let stop = app.stop_handle();
        app.component::<InputState>(
            "main",
            Setup::Supplied(InputState {
                started: true,
                received: vec![],
            }),
        )?;
        let mut graph = app.finish()?;
        let (_, initial) = mpsc::sync_channel::<u32>(1);
        graph.initial_input("main", "sample", initial)?;
        let error = Runner::default()
            .run(graph)
            .err()
            .expect("missing initial sample");
        assert!(stop.request().is_err());
        assert_eq!(
            error.downcast_ref::<ExecutionError>(),
            Some(&ExecutionError::Invocation)
        );
        Ok(())
    }

    // Both payload types and the array width participate in the binding.
    trait Data: PortPayload + Send + Sync + Default + 'static {}
    impl Data for u32 {}
    impl Data for u64 {}
    #[derive(Reactor)]
    #[interface(input: Input<T>, other: Input<U>)]
    #[reactor(config = mpsc::SyncSender<[T; N]>)]
    #[resources(sample: Physical<[T; N]>)]
    struct Generic<T: Data + Copy, U: Data, const N: usize> {
        received: Option<[T; N]>,
        other: std::marker::PhantomData<U>,
    }
    #[reactions]
    impl<T: Data + Copy, U: Data, const N: usize> Generic<T, U, N> {
        #[init]
        fn new(sample: mpsc::SyncSender<[T; N]>) -> Self {
            assert!(sample.try_send([T::default(); N]).is_ok());
            Self {
                received: None,
                other: std::marker::PhantomData,
            }
        }
        #[reaction]
        fn observe(&mut self, #[trigger(sample)] value: &[T; N], stop: Stop) -> ReactionResult {
            self.received = Some(*value);
            stop.request()
        }
    }
    #[test]
    fn generic_context_preserves_parameters_and_bounds_in_live_initialization() -> anyhow::Result<()>
    {
        type Device = Generic<u32, u64, 2>;
        let (tx, rx) = mpsc::sync_channel(1);
        let mut app = ApplicationBuilder::immediate("generic")?;
        app.component::<Device>("main", tx)?;
        let mut graph = app.finish()?;
        let (_, wrong) = mpsc::sync_channel::<[u32; 3]>(1);
        assert!(graph.initial_input("main", "sample", wrong).is_err());
        graph.initial_input("main", "sample", rx)?;
        let run = Runner::default().run(graph)?;
        assert_eq!(run.state::<Device>("main").unwrap().received, Some([0, 0]));
        Ok(())
    }

    #[derive(Reactor)]
    #[reactor(config = mpsc::Sender<ExecutionClock>)]
    struct ClockProbe;

    #[reactions]
    impl ClockProbe {
        #[init]
        fn new(tx: mpsc::Sender<ExecutionClock>, #[clock] clock: ExecutionClock) -> Self {
            tx.send(clock).unwrap();
            Self
        }
    }

    #[test]
    fn only_native_initializers_share_execution_time() -> anyhow::Result<()> {
        let (tx, rx) = mpsc::channel();
        let mut target = ApplicationBuilder::with_bounds("clocks", Default::default())?;
        let error = target
            .component::<ClockProbe>("probe", tx.clone())
            .expect_err("hosted clock");
        assert!(error.to_string().contains("#[clock]"), "{error}");
        assert!(error.to_string().contains("probe"), "{error}");
        let graph = || -> anyhow::Result<_> {
            let mut app = ApplicationBuilder::immediate("clocks")?;
            app.component::<ClockProbe>("left", tx.clone())?;
            app.component::<ClockProbe>("right", tx.clone())?;
            app.finish()
        };
        let error = graph()?.run_logical(None).err().expect("native clock");
        assert!(error.to_string().contains("#[clock]"));
        assert!(rx.try_recv().is_err());

        graph()?.run()?;
        let first = rx.try_recv()?;
        let second = rx.try_recv()?;
        let before = first.elapsed();
        let sample = second.elapsed();
        assert!((before..=first.elapsed()).contains(&sample));
        Ok(())
    }

    #[derive(Reactor)]
    #[reactor(config=StopHandle)]
    struct Controlled {
        start: mpsc::Sender<()>,
        worker: std::thread::JoinHandle<StopHandle>,
        shutdown: Option<Tag>,
    }

    #[reactions]
    impl Controlled {
        #[init]
        fn new(stop: StopHandle) -> Self {
            let (start, ready) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                ready.recv().unwrap();
                stop.request().unwrap();
                stop
            });
            Self {
                start,
                worker,
                shutdown: None,
            }
        }

        #[reaction(startup)]
        fn start(&self) {
            self.start.send(()).unwrap();
        }

        #[reaction(shutdown)]
        fn shutdown(&mut self, tag: Tag) {
            self.shutdown = Some(tag);
        }
    }

    #[test]
    fn initialized_worker_can_stop_only_its_execution() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("controlled")?;
        let stop = app.stop_handle();
        let instance = app.component::<Controlled>("main", stop)?;
        let graph = app.finish()?;
        let timeout = Duration::from_secs(5);
        let mut run = Runner::default().with_timeout(timeout).run(graph)?;
        let state = run.take_state::<Controlled>(&instance).unwrap();
        assert!(state.shutdown.unwrap().offset() < timeout);
        assert!(state.worker.join().unwrap().request().is_err());
        Ok(())
    }
}

#[path = "../examples/async_callback.rs"]
mod async_callback;

mod callbacks {
    use super::async_callback::*;
    use boomerang::prelude::*;
    use boomerang_util::runner::Runner;
    use std::{sync::mpsc, time::Duration};

    #[derive(Resources)]
    struct CombinedEvents {
        #[default(Timer::every(core::time::Duration::from_millis(200)))]
        tick: Timer,
        reply: Physical<u32>,
    }
    #[derive(Reactor)]
    #[reactor(resources=CombinedEvents, config=Requests)]
    struct Combined {
        sender: AsyncCallback,
        received: u32,
    }

    #[reactions]
    impl Combined {
        #[init]
        fn new(requests: Requests) -> Self {
            Self {
                sender: AsyncCallback {
                    requests,
                    requested: 0,
                },
                received: 0,
            }
        }

        #[reaction(tick)]
        fn request(&mut self) {
            self.sender.request();
        }

        #[reaction]
        fn callback(
            &mut self,
            #[trigger(reply)] value: &u32,
            tag: Tag,
            stop: Stop,
        ) -> ReactionResult {
            receive(&mut self.received, *value, tag, stop)
        }
    }

    #[test]
    fn late_reply_returns_its_payload_after_timeout() -> anyhow::Result<()> {
        let (mut graph, worker) = build()?;
        let reply = graph.physical_input("receiver", "reply")?;
        let (run, sent) = send_replies(
            Runner::default().with_timeout(Duration::from_millis(20)),
            graph.compile()?,
            reply,
            worker,
        )?;
        assert_eq!(run.state::<AsyncCallback>("main").unwrap().requested, 1);
        assert_eq!(run.state::<Receiver>("receiver").unwrap().received, 0);
        assert_eq!(sent, Err(0));
        Ok(())
    }

    #[test]
    fn one_reactor_accepts_replies_between_its_timer_ticks() -> anyhow::Result<()> {
        let (requests, worker) = mpsc::channel();
        let mut app = ApplicationBuilder::immediate("async_callback")?;
        app.component::<Combined>("main", requests)?;
        let mut graph = app.finish()?;
        let reply = graph.physical_input("main", "reply")?;
        let (run, sent) = send_replies(Runner::default(), graph.compile()?, reply, worker)?;
        let state = run.state::<Combined>("main").unwrap();
        assert_eq!((state.sender.requested, state.received), (10, 20));
        assert_eq!(sent, Ok(()));
        Ok(())
    }
}

mod clock {
    include!("../examples/slowing_clock_physical.rs");

    #[test]
    fn physical_rescheduling_respects_minimum_delay() -> anyhow::Result<()> {
        let run = Runner::default()
            .with_timeout(Duration::from_millis(1500))
            .run(build()?)?;
        assert!(run.state::<SlowingClock>("main").unwrap().expected >= 500_000_000);
        Ok(())
    }
}

mod inactive_mode {
    include!("../examples/modal_physical_actions.rs");

    #[test]
    fn modal_physical_action_is_dropped_when_inactive_at_event_tag() -> anyhow::Result<()> {
        let run = Runner::default()
            .with_timeout(Duration::from_millis(70))
            .run(build()?)?;
        let state = run.state::<ModalPhysicalAction>("main").unwrap();
        assert!(state.left && state.resumed && !state.fired);
        Ok(())
    }
}

mod owned_inputs {
    use boomerang::prelude::*;

    #[derive(Default, Resources)]
    struct Events {
        sample: Physical<u32>,
    }

    #[derive(Reactor)]
    #[reactor(resources = Events, config = u32)]
    struct Device(Option<u32>);

    #[reactions]
    impl Device {
        #[init]
        fn new(value: u32, #[sender(sample)] producer: PhysicalSender<u32>) -> Self {
            // The owner cannot service its inbox until initialization returns.
            assert_eq!(producer.try_send(value), Err(value));
            std::thread::spawn(move || {
                let limit = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while producer.try_send(value).is_err() {
                    assert!(std::time::Instant::now() < limit);
                    std::thread::yield_now();
                }
            });
            Self(None)
        }

        #[reaction]
        fn receive(&mut self, #[trigger(sample)] value: &u32) {
            self.0 = Some(*value);
        }
    }

    #[derive(Resources)]
    struct Devices {
        sensors: [Child<Device>; 2],
    }

    #[derive(Default)]
    struct Pair;

    impl Reactor for Pair {
        type Interface = ();
        type Resources = Devices;
        type Config = ();

        fn configure(_: &()) -> Result<Devices, Error> {
            Ok(Devices {
                sensors: [Child::new(1)?, Child::new(2)?],
            })
        }
    }

    #[reactions]
    impl Pair {}

    #[test]
    fn each_initializer_targets_its_own_instance() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("devices")?;
        app.component::<Pair>("pair", ())?;
        let run = app.finish()?.run()?;
        assert_eq!(run.state::<Device>("pair/sensors[0]").unwrap().0, Some(1));
        assert_eq!(run.state::<Device>("pair/sensors[1]").unwrap().0, Some(2));
        Ok(())
    }

    #[test]
    fn metadata_validates_sender_payloads_before_installing_children() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::with_bounds("devices", Default::default())?;
        let error = app
            .component::<Mismatch>("pair", ())
            .expect_err("wrong payload");
        assert!(matches!(
            error.downcast_ref::<boomerang::builder::compiler::DeclarationError>(),
            Some(boomerang::builder::compiler::DeclarationError::InvalidSender(path)) if path == "sample"
        ));
        app.component::<Pair>("pair", ())?;
        Ok(())
    }

    #[derive(Reactor)]
    #[reactor(resources = Events)]
    struct Mismatch;

    #[reactions]
    impl Mismatch {
        #[init]
        fn new(
            _: (),
            #[sender(sample)] _: PhysicalSender<u32>,
            #[sender(sample)] _: PhysicalSender<bool>,
        ) -> Self {
            panic!("invalid sender reached initialization")
        }
    }

    #[test]
    fn invalid_sender_leaves_no_input_on_the_graph() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("devices")?;
        assert!(app.component::<Mismatch>("invalid", ()).is_err());
        app.component::<Device>("left", 7)?;
        assert_eq!(
            app.finish()?.run()?.state::<Device>("left").unwrap().0,
            Some(7)
        );
        Ok(())
    }
}
