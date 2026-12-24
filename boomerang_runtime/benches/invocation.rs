//! Optimized callback-boundary costs. This harness does not measure scheduler throughput.
use boomerang_runtime::execution::context::{
    Context, OutputRef, OutputSlot, StagedCommand, Staging,
};
use boomerang_runtime::time::Tag;
use boomerang_runtime_types::image::{ActionIndex, PortIndex};
use criterion::{criterion_group, criterion_main, Criterion};
use std::{hint::black_box, time::Duration};

/// Exercise publication through the replacement callback journal without scheduler work.
#[inline(never)]
fn replacement_port(state: &mut u64) -> u64 {
    let mut staging = Staging::<u64, 1>::default();
    let mut slot = OutputSlot::default();
    *state = state.wrapping_add(1);
    let mut output = OutputRef::new(&mut slot);
    Context::new(Tag::ZERO, &mut staging).set_output(&mut output, *state);
    let (position, value) = slot.take().unwrap();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value,
            },
            Some(position),
        )
        .ok()
        .unwrap();
    let command = staging.drain().next().unwrap();
    match command {
        StagedCommand::Port { value, .. } => value,
        _ => unreachable!(),
    }
}

/// Fill and drain the actual fixed callback journal.
#[inline(never)]
fn journal<const N: usize>(seed: u64) -> u64 {
    let mut staging = Staging::<u64, N>::default();
    for index in 0..N {
        staging
            .push(
                StagedCommand::Schedule {
                    action: ActionIndex::new(0),
                    delay: Duration::ZERO,
                    value: black_box(seed.wrapping_add(index as u64)),
                },
                None,
            )
            .ok()
            .unwrap();
    }
    let mut result = 0u64;
    for command in staging.drain() {
        if let StagedCommand::Schedule { value, .. } = command {
            result = result.wrapping_add(value);
        }
    }
    result
}

/// Run the runtime kernels without compiler or legacy runtime dependencies.
fn invocation(c: &mut Criterion) {
    let mut state = black_box(0);
    c.bench_function("replacement/port-journal", |b| {
        b.iter(|| black_box(replacement_port(black_box(&mut state))))
    });
    let mut group = c.benchmark_group("journal");
    group.bench_function("1", |b| b.iter(|| black_box(journal::<1>(black_box(7)))));
    group.bench_function("8", |b| b.iter(|| black_box(journal::<8>(black_box(7)))));
    group.bench_function("32", |b| b.iter(|| black_box(journal::<32>(black_box(7)))));
    group.bench_function("256", |b| {
        b.iter(|| black_box(journal::<256>(black_box(7))))
    });
    group.finish();
}

criterion_group!(benches, invocation);
criterion_main!(benches);
