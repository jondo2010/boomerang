//! The build script collects metadata without running these methods.
use core::sync::atomic::{AtomicUsize, Ordering};
use rx::prelude::*;
#[path = "gain.rs"]
pub mod gain;

pub static STARTS: AtomicUsize = AtomicUsize::new(0);
pub static STOPS: AtomicUsize = AtomicUsize::new(0);
pub static OBSERVATIONS: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_os = "none"))]
pub static TIMER_TRACE: std::sync::Mutex<(u64, bool)> = std::sync::Mutex::new((0, true));
#[cfg(not(target_os = "none"))]
pub static TRACE: std::sync::Mutex<Vec<(u32, u32, Tag)>> = std::sync::Mutex::new(Vec::new());

// A non-Copy value exercises ownership transfer through both payload pools.
pub struct Sample(pub u64);
impl rx::PortPayload for Sample {
    const KEY: rx::SchemaKey = rx::SchemaKey::new("authoring/sample/v1");
}
pub type Pair = (u32, u32);
pub type Reading = (Sample, [u8; 16]);

#[derive(Default, Interface)]
pub struct SourcePorts {
    pub sample: Output<Reading>,
    pub pair: Output<Pair>,
    pub output: Output<u32>,
}
#[derive(Resources)]
pub struct Timing {
    tick: Once,
    pulse: Timer,
}
pub static INITIALIZERS: AtomicUsize = AtomicUsize::new(0);
pub struct Source {
    #[cfg(target_os = "none")]
    peripheral: cortex_m::peripheral::SYST,
}
impl Reactor for Source {
    type Interface = SourcePorts;
    type Resources = Timing;
    type Config = u64;
    fn configure(offset: &u64) -> Result<Timing, rx::Error> {
        Ok(Timing {
            tick: Once(*offset),
            pulse: Timer::with_offset(1, 2),
        })
    }
}
#[reactions]
impl Source {
    #[init(fallible)]
    pub fn acquire(_: u64) -> Result<Self, rx::Error> {
        INITIALIZERS.fetch_add(1, Ordering::SeqCst);
        Ok(Self {
            #[cfg(target_os = "none")]
            peripheral: cortex_m::Peripherals::take()
                .ok_or("peripherals unavailable")?
                .SYST,
        })
    }
    #[reaction(tick, pulse)]
    fn publish(
        &self,
        #[read(tick)] tick: Presence,
        #[read(pulse)] pulse: Presence,
        tag: Tag,
        #[write(output)] mut port: Out<u32>,
        #[write(sample)] mut sample: Out<Reading>,
        #[write(pair)] mut pair: Out<Pair>,
    ) -> ReactionResult {
        #[cfg(not(target_os = "none"))]
        {
            let mut trace = TIMER_TRACE.lock().unwrap();
            let expected = 2 * trace.0 + 1;
            trace.1 &= (tag, tick.0, pulse.0)
                == (
                    Tag::new(core::time::Duration::from_nanos(expected), 0),
                    expected == 5,
                    true,
                );
            trace.0 += 1;
        }
        #[cfg(target_os = "none")]
        core::hint::black_box((tag, pulse.0));
        if !tick.0 {
            return Ok(());
        }
        #[cfg(target_os = "none")]
        core::hint::black_box(&self.peripheral);
        sample.set((Sample(42), [7; 16]))?;
        pair.set((12, 34))?;
        port.set(1)
    }
}

#[derive(Default, Interface)]
pub struct ObserverPorts {
    pub sample: Input<Reading>,
    pub pair: Input<Pair>,
    pub left: Input<u32>,
    pub right: Input<u32>,
}
#[derive(Default, Reactor)]
#[reactor(interface=ObserverPorts)]
pub struct Observer;
#[reactions]
impl Observer {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction]
    fn record(
        &self,
        #[trigger(left)] a: Option<&u32>,
        tag: Tag,
        #[trigger(right)] b: Option<&u32>,
        #[read(sample)] sample: Option<&Reading>,
        #[read(pair)] pair: Option<&Pair>,
        stop: Stop,
    ) -> ReactionResult {
        let (sample, bytes) = sample.ok_or("missing sample")?;
        if sample.0 != 42 || bytes != &[7; 16] || pair != Some(&(12, 34)) {
            return Err("incorrect sample");
        }
        let observation = (*a.ok_or("missing left")?, *b.ok_or("missing right")?, tag);
        #[cfg(not(target_os = "none"))]
        TRACE.lock().unwrap().push(observation);
        #[cfg(target_os = "none")]
        core::hint::black_box(observation);
        OBSERVATIONS.fetch_add(1, Ordering::SeqCst);
        stop.request()
    }
}

#[derive(Reactor)]
pub struct Hello(bool);
#[reactions]
impl Hello {
    #[init]
    fn new(_: ()) -> Self {
        INITIALIZERS.fetch_add(1, Ordering::SeqCst);
        Self(false)
    }
    #[reaction(startup)]
    fn start(&mut self) {
        self.0 = true;
        STARTS.fetch_add(1, Ordering::SeqCst);
    }
    #[reaction(shutdown)]
    fn finish(&self) -> ReactionResult {
        if !self.0 {
            return Err("missing startup");
        }
        STOPS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(not(target_os = "none"))]
pub fn check_trace(logical: bool) {
    let (ticks, valid) = *TIMER_TRACE.lock().unwrap();
    assert!(valid && ticks >= 3);
    if logical {
        assert_eq!(ticks, 3);
    }
    println!("timer activations = {ticks}");
    let trace = TRACE.lock().unwrap();
    let counts = [&STARTS, &OBSERVATIONS, &STOPS].map(|n| n.load(Ordering::SeqCst));
    println!("startup, observation, shutdown = {counts:?}, values = {trace:?}");
    assert_eq!(counts, [1, 1, 1]);
    assert_eq!(
        trace.as_slice(),
        [(2, 3, Tag::new(core::time::Duration::from_nanos(5), 0))]
    );
}
