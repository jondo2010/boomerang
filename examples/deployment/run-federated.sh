#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
bin="${CARGO_TARGET_DIR:-target}/debug"
if (( $# )); then
    echo "Usage: $0" >&2
    exit 2
fi
cargo build -p deployment --bin federated --bin rti

# Start the members once the RTI reports its assigned loopback port.
"$bin/rti" --listen 127.0.0.1:0 | {
    read -r status address
    [[ $status == listening && -n $address ]]
    echo "listening $address"
    "$bin/federated" consumer --rti "$address" &
    consumer=$!
    trap 'kill "$consumer" 2>/dev/null || true' EXIT
    "$bin/federated" producer --rti "$address"
    wait "$consumer"
    trap - EXIT
    cat
}
