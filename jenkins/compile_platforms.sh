#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"

discovered_bids=$(python3 jenkins/discover_platforms.py --format lines)
if [[ -z "$discovered_bids" ]]; then
    echo "No platform defconfigs found under platform/" >&2
    exit 1
fi

failed=()
count=0
start=$SECONDS
while IFS= read -r bid; do
    count=$((count + 1))
    echo "Check ${bid}"
    bid_start=$SECONDS
    if ! make -j1 defconfig ci-check BID="$bid" MODE=release; then
        failed+=("$bid")
        echo "Check failed for ${bid}" >&2
    fi
    echo "${bid} elapsed: $((SECONDS - bid_start)) s"
done <<< "$discovered_bids"
echo "Compile checks elapsed: $((SECONDS - start)) s (${count} platforms)"

if [[ "${#failed[@]}" -ne 0 ]]; then
    echo "Failed platforms (${#failed[@]}): ${failed[*]}" >&2
    exit 1
fi
