use boomerang::prelude::*;
use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
#[cfg(not(windows))]
use pprof::criterion::{Output as ProfileOutput, PProfProfiler};

#[derive(Clone, Copy, Debug)]
enum Topology {
    Zip,
    Broadcast,
    Cartesian,
}

impl Topology {
    fn as_str(self) -> &'static str {
        match self {
            Topology::Zip => "zip",
            Topology::Broadcast => "broadcast",
            Topology::Cartesian => "cartesian",
        }
    }
}

#[derive(Interface, Default)]
struct Ports {
    inputs: Bank<Input<u64>>,
    outputs: Bank<Output<u64>>,
}

#[derive(Resources, Default)]
struct Actions {
    tick: Logical<()>,
}

struct BenchState {
    remaining: usize,
    width: usize,
    checksum: u64,
}

impl Case {
    fn sources(&self) -> usize {
        match self.topology {
            Topology::Broadcast => 1,
            _ => self.width,
        }
    }
}

impl Reactor for BenchState {
    type Config = Case;
    type Resources = Actions;
    type Interface = Ports;

    fn configure(_: &Case) -> Result<Actions, Error> {
        Ok(Actions::default())
    }

    fn interface(case: &Case) -> Result<Ports, Error> {
        Ok(Ports {
            inputs: Bank::new(case.width, |_| Input::default()),
            outputs: Bank::new(case.sources(), |_| Output::default()),
        })
    }
}

#[reactions]
impl BenchState {
    #[init]
    fn new(case: Case) -> Self {
        Self {
            remaining: case.iterations,
            width: case.sources(),
            checksum: 0,
        }
    }

    #[reaction(startup)]
    fn start(&self, mut tick: Schedule<()>) -> ReactionResult {
        tick.now(())?;
        Ok(())
    }

    #[reaction(tick)]
    fn publish(
        &mut self,
        mut tick: Schedule<()>,
        #[write(outputs)] mut outputs: Outputs<u64>,
        stop: Stop,
    ) -> ReactionResult {
        for i in 0..self.width {
            outputs.set(i, i as u64)?;
        }
        self.remaining -= 1;
        if self.remaining == 0 {
            stop.request()?;
        } else {
            tick.now(())?;
        }
        Ok(())
    }

    #[reaction]
    fn receive(&mut self, #[trigger(inputs)] inputs: Inputs<u64>) {
        let sum = inputs
            .enumerate_present()
            .map(|(_, value)| *value)
            .sum::<u64>();
        self.checksum = self.checksum.wrapping_add(sum);
    }
}

#[derive(Clone, Copy)]
struct Case {
    topology: Topology,
    width: usize,
    iterations: usize,
}

fn bench(c: &mut Criterion) {
    let cases = [
        Case {
            topology: Topology::Zip,
            width: 1,
            iterations: 10_000,
        },
        Case {
            topology: Topology::Zip,
            width: 4,
            iterations: 10_000,
        },
        Case {
            topology: Topology::Zip,
            width: 16,
            iterations: 5_000,
        },
        Case {
            topology: Topology::Zip,
            width: 64,
            iterations: 1_000,
        },
        Case {
            topology: Topology::Broadcast,
            width: 1,
            iterations: 10_000,
        },
        Case {
            topology: Topology::Broadcast,
            width: 4,
            iterations: 10_000,
        },
        Case {
            topology: Topology::Broadcast,
            width: 16,
            iterations: 5_000,
        },
        Case {
            topology: Topology::Broadcast,
            width: 64,
            iterations: 1_000,
        },
        Case {
            topology: Topology::Cartesian,
            width: 1,
            iterations: 5_000,
        },
    ];

    let mut group = c.benchmark_group("port_bank");
    group.sample_size(25);

    for case in cases {
        let id = BenchmarkId::new(case.topology.as_str(), case.width);
        group.throughput(Throughput::Elements(case.iterations as u64));
        group.bench_with_input(id, &case, |b, case| {
            b.iter_batched(
                || {
                    let mut app = ApplicationBuilder::immediate("port-bank").unwrap();
                    let bank = app.component::<BenchState>("main", *case).unwrap();
                    for (i, output) in bank.ports.outputs.iter().enumerate() {
                        match case.topology {
                            Topology::Zip => app.connect(output, &bank.ports.inputs[i]).unwrap(),
                            Topology::Broadcast | Topology::Cartesian => {
                                for input in &bank.ports.inputs {
                                    app.connect(output, input).unwrap();
                                }
                            }
                        }
                    }
                    let graph = app.finish().unwrap();
                    graph.compile().unwrap()
                },
                |compiled| {
                    let run = compiled.run_logical(None).unwrap();
                    let state = run.state::<BenchState>("main").unwrap();
                    assert_eq!(state.remaining, 0);
                    let n = case.sources() as u64;
                    assert_eq!(state.checksum, n * (n - 1) / 2 * case.iterations as u64);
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
            criterion.with_profiler(PProfProfiler::new(100, ProfileOutput::Flamegraph(None)));
    }
    criterion
}

criterion_group! {
    name = benches;
    config = criterion_config();
    targets = bench
}
criterion_main!(benches);
