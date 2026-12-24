//! Complete generated application execution; setup and final owner destruction are untimed.
use boomerang_scheduler_bench::*;
use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use std::time::{Duration, Instant};

fn case<A>(
    c: &mut Criterion,
    name: &str,
    size: u64,
    new: impl Fn() -> A,
    run: impl Fn(&mut A),
    validate: impl Fn(A),
) {
    let mut app = new();
    run(&mut app);
    validate(app);
    let mut group = c.benchmark_group(format!("{PAYLOAD}/{name}"));
    group.throughput(Throughput::Elements(
        2 + MESSAGES as u64 * (size + 1) + size,
    ));
    group.bench_function("execution", |b| {
        b.iter_custom(|iterations| {
            let mut elapsed = Duration::ZERO;
            for _ in 0..iterations {
                let mut app = new();
                let start = Instant::now();
                run(black_box(&mut app));
                elapsed += start.elapsed();
                black_box(&app);
                drop(app);
            }
            elapsed
        })
    });
    group.finish();
}

fn scheduler(c: &mut Criterion) {
    macro_rules! graph {
        ($module:ident, $name:literal, $size:literal) => {
            case(c, $name, $size, $module::new, $module::run, |app| {
                $module::validate(&app)
            });
        };
    }
    graph!(chain_4, "chain/4", 4);
    graph!(chain_16, "chain/16", 16);
    graph!(fanout_4, "fanout/4", 4);
    graph!(fanout_16, "fanout/16", 16);
}
criterion_group!(benches, scheduler);
criterion_main!(benches);
