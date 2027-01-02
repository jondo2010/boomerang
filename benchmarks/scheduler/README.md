# Scheduler regression benchmark

The benchmark compares generated applications with equivalent legacy scheduler workloads.
Each graph has one source and either four or sixteen consumers in a chain or fanout.
Each source sends 32 messages. Both schedulers finish at logical time 33 ns.

The timed interval covers startup, message delivery, callbacks, and graceful shutdown.
Construction and final owner destruction occur outside the timer.
Before timing, both fixtures verify the callback counts and checksums for every reactor.

Compare each generated execution time with its matching legacy time on the same host.
The S4 regression limit is 1.1 times the sequential legacy time for each of the twelve cases.
The typed-worker prototype measured 0.539 times legacy across these workloads.
Compare geometric means over matching workloads and the same timed interval.
Run the legacy features only in the extracted baseline directory below.

## Compare independent revisions

Use the frozen S5 source at `4e488f5db6063d1e2e57b1a2dae12e52e99c188a`.
The private archive contains `base.tar` from `git archive`, the ignored S7 root
`Cargo.lock`, `SHA256SUMS` and the host and toolchain manifest.
The lockfile has no verified S4 provenance. Keep the archive outside Git.

Set `archive` to the absolute archive path. Start in the candidate workspace root.
Use the recorded Rust toolchain and host settings for both runs.
Supply the candidate's reviewed lockfile separately if its dependencies changed.
For the original S7.2 candidate, copy the archived lockfile if the root lockfile is absent.
Cargo needs registry access unless its cache contains all required dependencies.

Run this script in a fresh shell. Keep the host idle during timing.
Use the default Criterion sampling settings and the same compilation flags on both sides.

```sh
set -eu
unset CRITERION_HOME
candidate=$PWD
work=$(mktemp -d)
work=$(cd "$work" && pwd)
echo "$work"
(cd "$archive" && shasum -a 256 -c SHA256SUMS)
mkdir "$work/base"
tar -xf "$archive/base.tar" -C "$work/base"
cp "$archive/Cargo.lock" "$work/base/"
(
    cd "$work/base"
    export CARGO_TARGET_DIR="$work/base-target"
    cargo metadata --locked --format-version 1 > "$work/base.json"
    for features in legacy legacy,owned legacy,move-only; do
        cargo bench --locked -p boomerang_scheduler_bench --bench scheduler --features "$features"
    done
    cmp Cargo.lock "$archive/Cargo.lock"
)
(
    cd "$candidate"
    export CARGO_TARGET_DIR="$work/candidate-target"
    cargo metadata --locked --format-version 1 > "$work/candidate.json"
    cargo bench --locked -p boomerang_scheduler_bench --bench scheduler
    for features in owned move-only; do
        cargo bench --locked -p boomerang_scheduler_bench --bench scheduler --features "$features"
    done
)
python3 scripts/compare-scheduler.py "$work/base-target/criterion" "$work/candidate-target/criterion"
```

Check the workload and timer boundaries above before accepting results.
The harness checks sent counts, callback counts and checksums before sampling.
Both paths request a 33 ns stop. The harness does not assert the final timestamp directly.

The comparator reads Criterion's `full_id` from each `new/benchmark.json`.
It skips generated companions in the base results.
It pairs each sequential legacy case with the generated candidate by payload, graph and size.
For example, `u64/legacy/sequential/chain/4/execution` pairs with `u64/chain/4/execution`.
Use fresh roots for every trial. Criterion can retain old results under `new`.

S7 uses `mean.point_estimate` in nanoseconds from each adjacent `estimates.json`.
Divide the candidate mean by the base mean. Apply the limit before rounding.
Exit code 0 means all twelve ratios pass. Code 1 identifies measured regressions.
Code 2 indicates invalid input. The geometric mean and the prototype comparison are informational.
Preserve both raw result trees, the command status and the report outside Git.
Record runtime-compiled costs separately.
