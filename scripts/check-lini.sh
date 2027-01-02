#!/usr/bin/env bash
# Exercise real topologies with the same strict compiler as the website.
set -euo pipefail
cd "$(dirname "$0")/.."
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT

# Both startup and the completion callback print to stdout during a normal run.
cargo build -q -p boomerang --example hello_world
example="$(cd "${CARGO_TARGET_DIR:-target}/debug/examples" && pwd)/hello_world"
(
    cd "$output"
    export BOOM_REACTION_GRAPH=true
    "$example" --reaction-graph explicit.lini >stdout
    test -s explicit.lini
    test ! -s stdout
    "$example" >stdout
    test -s target/boomerang/diagrams/hello_world.lini
    test ! -s stdout
    if "$example" --reaction-graph . 2>error; then
        echo "Expected an error writing to a directory" >&2
        exit 1
    fi
)

# Cover nesting, lane pairing, broadcast feedback and shared lifecycle events.
for example in gain hierarchy threading_multiport modal_multiport_bank modal_startup_shutdown; do
    cargo run -q -p boomerang --example "$example" -- --reaction-graph "$output/$example.lini"
done

# Panel summaries retain both ends of a broadcast even without a matrix.
cargo run -q -p boomerang --example modal_multiport_bank -- \
    --reaction-graph "$output/bank.lini" --reaction-graph-layout panels
grep -q 'nodes.*[.]output.*nodes.*[.]input' "$output/bank.lini"

# The delay reactor schedules a local action in the expanded view.
cargo run -q -p boomerang --example action_delay -- \
    --reaction-graph "$output/action_delay.lini" --reaction-graph-layout expanded

# The synthetic tracker has cyclic wiring across multiple root reactors.
for layout in auto expanded panels split; do
    cargo run -q -p vision-tracker -- --synthetic \
        --reaction-graph "$output/$layout.lini" --reaction-graph-layout "$layout"
done
cmp "$output/auto.lini" "$output/panels.lini"
compgen -G "$output/split.*.lini" >/dev/null
for source in "$output"/*.lini; do
    lini --strict --check "$source"
done
