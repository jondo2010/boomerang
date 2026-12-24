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
            let run = execute(Runner::default(), supplied, count.clone())?;
            let state = run.state::<InputState>("main").unwrap();
            assert!(state.started);
            assert_eq!(state.received, if supplied { [7] } else { [42] });
            assert_eq!(count.load(Ordering::SeqCst), 1);
        }
        Ok(())
    }
    #[test]
    fn missing_initial_value_cancels_before_startup() -> anyhow::Result<()> {
        let mut app = TopologyBuilder::new("cancel")?;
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
    #[derive(Interface, Default)]
    struct Ports<T: Data, U: Data> {
        input: Input<T>,
        other: Input<U>,
    }
    #[derive(Resources, Default)]
    struct Samples<T: Data, const N: usize> {
        sample: Physical<[T; N]>,
    }
    #[derive(Reactor)]
    #[reactor(interface=Ports<T,U>,resources=Samples<T,N>,config=mpsc::SyncSender<[T;N]>)]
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
        let mut app = TopologyBuilder::new("generic")?;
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
        let mut app = TopologyBuilder::new("controlled")?;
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

mod callbacks {
    include!("../examples/async_callback.rs");

    #[derive(Resources)]
    struct CombinedEvents {
        tick: Timer,
        reply: Physical<u32>,
    }
    impl Default for CombinedEvents {
        fn default() -> Self {
            Self {
                tick: Timer::periodic(200_000_000),
                reply: Default::default(),
            }
        }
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
        let (run, sent) = execute(Runner::default().with_timeout(Duration::from_millis(20)))?;
        assert_eq!(run.state::<AsyncCallback>("main").unwrap().requested, 1);
        assert_eq!(run.state::<Receiver>("receiver").unwrap().received, 0);
        assert_eq!(sent, Err(0));
        Ok(())
    }

    #[test]
    fn one_reactor_accepts_replies_between_its_timer_ticks() -> anyhow::Result<()> {
        let (requests, worker) = mpsc::channel();
        let mut app = TopologyBuilder::new("async_callback")?;
        app.component::<Combined>("main", requests)?;
        let (run, sent) = send_replies(Runner::default(), app.finish()?, "main", worker)?;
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
        let run = execute(Runner::default())?;
        assert!(run.state::<SlowingClock>("main").unwrap().expected >= 500_000_000);
        Ok(())
    }
}

mod inactive_mode {
    include!("../examples/modal_physical_actions.rs");

    #[test]
    fn modal_physical_action_is_dropped_when_inactive_at_event_tag() -> anyhow::Result<()> {
        let run = execute(Runner::default())?;
        let state = run.state::<ModalPhysicalAction>("main").unwrap();
        assert!(state.left && state.resumed && !state.fired);
        Ok(())
    }
}
