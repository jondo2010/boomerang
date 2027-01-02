//! Copyright (C) 2021 TU Dresden
//!
//! Micro-benchmark from the Savina benchmark suite.
//! See documentation in the C++ version.
//!
//! @author Clément Fournier

use boomerang::prelude::*;
use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
#[cfg(not(windows))]
use pprof::criterion::{Output as ProfileOutput, PProfProfiler};

#[derive(Default, Interface)]
struct PingPorts {
    start: Input<()>,
    pong: Input<()>,
    ping: Output<()>,
    finished: Output<()>,
}

#[derive(Default, Resources)]
struct Actions {
    serve: Logical<()>,
}

#[derive(Reactor)]
#[reactor(interface = PingPorts, resources = Actions, config = usize)]
struct Ping {
    count: usize,
    pings_left: usize,
}

#[reactions]
impl Ping {
    #[init]
    fn new(count: usize) -> Self {
        Self {
            count,
            pings_left: 0,
        }
    }

    #[reaction(start)]
    fn start(&mut self, mut serve: Schedule<()>) -> ReactionResult {
        self.pings_left = self.count;
        serve.now(())?;
        Ok(())
    }

    #[reaction(serve)]
    fn serve(&mut self, #[write(ping)] mut ping: Out<()>) -> ReactionResult {
        ping.set(())?;
        self.pings_left -= 1;
        Ok(())
    }

    #[reaction(pong)]
    fn reply(
        &self,
        mut serve: Schedule<()>,
        #[write(finished)] mut finished: Out<()>,
    ) -> ReactionResult {
        if self.pings_left == 0 {
            finished.set(())?;
        } else {
            serve.now(())?;
        }
        Ok(())
    }
}

#[derive(Default, Interface)]
struct Ports {
    input: Input<()>,
    output: Output<()>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Pong {
    count: usize,
}

#[reactions]
impl Pong {
    #[init]
    fn new(_: ()) -> Self {
        Self { count: 0 }
    }

    #[reaction(input)]
    fn reply(&mut self, mut output: Out<()>) -> ReactionResult {
        self.count += 1;
        output.set(())
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Main;

#[reactions]
impl Main {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }

    #[reaction(startup)]
    fn start(&self, mut output: Out<()>) -> ReactionResult {
        output.set(())
    }

    #[reaction(input)]
    fn done(&self, stop: Stop) -> ReactionResult {
        stop.request()
    }
}

fn bench(c: &mut Criterion) {
    let mut group = c.benchmark_group("ping_pong");

    for count in [100, 10_000, 1_000_000].into_iter() {
        group.sample_size(25);
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &count, |b, &count| {
            b.iter_batched(
                || {
                    let mut app = ApplicationBuilder::immediate("ping-pong").unwrap();
                    let main = app.component::<Main>("main", ()).unwrap();
                    let ping = app.component::<Ping>("ping", count).unwrap();
                    let pong = app.component::<Pong>("pong", ()).unwrap();
                    app.connect(&main.ports.output, &ping.ports.start).unwrap();
                    app.connect(&ping.ports.ping, &pong.ports.input).unwrap();
                    app.connect(&pong.ports.output, &ping.ports.pong).unwrap();
                    app.connect(&ping.ports.finished, &main.ports.input)
                        .unwrap();
                    let graph = app.finish().unwrap();
                    graph.compile().unwrap()
                },
                |compiled| {
                    let run = compiled.run_logical(None).unwrap();
                    let ping = run.state::<Ping>("ping").unwrap();
                    assert_eq!(ping.count, count);
                    assert_eq!(ping.pings_left, 0);
                    assert_eq!(run.state::<Pong>("pong").unwrap().count, count);
                },
                BatchSize::SmallInput,
            );
        });
    }
}

fn criterion_config() -> Criterion {
    let mut criterion = Criterion::default();
    #[cfg(not(windows))]
    if std::env::var_os("BOOMERANG_PROFILE").is_some() {
        criterion =
            criterion.with_profiler(PProfProfiler::new(5000, ProfileOutput::Flamegraph(None)));
    }
    criterion
}

criterion_group! {
    name = benches;
    config = criterion_config();
    targets = bench
}
criterion_main!(benches);
