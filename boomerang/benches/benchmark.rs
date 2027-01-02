use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion};

use boomerang::prelude::*;

#[derive(Default, Interface)]
struct Ports {
    input: Input<u32>,
    output: Output<u32>,
}

#[derive(Resources)]
struct Clock {
    tick: Timer,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            tick: Timer::with_offset(100_000_000, 1_000_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports, resources = Clock)]
struct HelloBench(u32);

#[reactions]
impl HelloBench {
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }

    #[reaction(tick)]
    fn publish(&mut self, mut output: Out<u32>) -> ReactionResult {
        self.0 += 1;
        output.set(self.0)
    }

    #[reaction]
    fn receive(&self, value: &u32, stop: Stop) -> ReactionResult {
        if *value >= 10_000 {
            stop.request()?;
        }
        Ok(())
    }
}

fn bench(c: &mut Criterion) {
    let mut group = c.benchmark_group("benchmark");

    for count in [100, 1000].into_iter() {
        group.sample_size(count);
        group.bench_with_input(BenchmarkId::from_parameter(count), &count, |b, &_count| {
            b.iter_batched(
                || {
                    let mut graph = ApplicationBuilder::immediate("benchmark").unwrap();
                    let timer = graph.component::<HelloBench>("timer", ()).unwrap();
                    graph
                        .connect(&timer.ports.output, &timer.ports.input)
                        .unwrap();
                    let graph = graph.finish().unwrap();
                    graph.compile().unwrap()
                },
                |compiled| {
                    let run = compiled.run_logical(None).unwrap();
                    assert_eq!(run.state::<HelloBench>("timer").unwrap().0, 10_000);
                },
                BatchSize::SmallInput,
            );
        });
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
