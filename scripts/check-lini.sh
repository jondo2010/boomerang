#!/usr/bin/env bash
# Exercise real topologies with the same strict compiler as the website.
set -euo pipefail
cd "$(dirname "$0")/.."
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT

# Cover nesting, lane pairing, broadcast feedback and shared lifecycle events.
for example in gain hierarchy threading_multiport modal_multiport_bank modal_startup_shutdown; do
    cargo run -q -p boomerang --example "$example" -- --fast-forward --reaction-graph "$output/$example.lini"
done

# Panel summaries retain both ends of a broadcast even without a matrix.
cargo run -q -p boomerang --example modal_multiport_bank -- -f \
    --reaction-graph "$output/bank.lini" --reaction-graph-layout panels
grep -q 'nodes.*[.]output.*nodes.*[.]input' "$output/bank.lini"

# A scripted source schedules a local action in the expanded view.
cargo run -q -p vision-tracker -- --scripted -f \
    --reaction-graph "$output/scripted.lini" --reaction-graph-layout expanded

# The synthetic tracker has cyclic wiring across multiple root reactors.
for layout in auto expanded panels split; do
    cargo run -q -p vision-tracker -- --synthetic --timeout 0s \
        --reaction-graph "$output/$layout.lini" --reaction-graph-layout "$layout"
done
cmp "$output/auto.lini" "$output/panels.lini"
compgen -G "$output/split.*.lini" >/dev/null
for source in "$output"/*.lini; do
    lini --strict --check "$source"
done
