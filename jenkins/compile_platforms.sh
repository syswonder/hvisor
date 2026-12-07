#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"

bids=()
while IFS= read -r bid || [[ -n "$bid" ]]; do
    bids+=("$bid")
done < jenkins/compile-bids.txt
if [[ "${#bids[@]}" -eq 0 ]]; then
    echo "jenkins/compile-bids.txt is empty" >&2
    exit 1
fi

failed=()
start=$SECONDS
for bid in "${bids[@]}"; do
    echo "Check ${bid}"
    bid_start=$SECONDS
    if [[ ! -f "platform/${bid}/kconfig/defconfig" ]] ||
        ! make -j1 defconfig ci-check BID="$bid" MODE=release; then
        failed+=("$bid")
        echo "Check failed for ${bid}" >&2
    fi
    echo "${bid} elapsed: $((SECONDS - bid_start)) s"
done
echo "Compile checks elapsed: $((SECONDS - start)) s (${#bids[@]} platforms)"

if [[ "${#failed[@]}" -ne 0 ]]; then
    echo "Failed platforms (${#failed[@]}): ${failed[*]}" >&2
    exit 1
fi
