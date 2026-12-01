#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

compile_bid() {
    local bid="$1"
    make -j1 defconfig BID="$bid" MODE=release || return
    if [[ "$bid" != x86_64/* ]]; then
        make -j1 dtb BID="$bid" MODE=release || return
    fi
    make -j1 all BID="$bid" MODE=release
}

mapfile -t bids < jenkins/compile-bids.txt
if [[ "${#bids[@]}" -eq 0 ]]; then
    echo "jenkins/compile-bids.txt is empty" >&2
    exit 1
fi

failed=()
start=$SECONDS
for bid in "${bids[@]}"; do
    echo "::group::Compile ${bid}"
    bid_start=$SECONDS
    if [[ ! -f "platform/${bid}/kconfig/defconfig" ]] || ! compile_bid "$bid"; then
        failed+=("$bid")
        echo "Failed to compile ${bid}" >&2
    fi
    echo "${bid} elapsed: $((SECONDS - bid_start)) s"
    echo "::endgroup::"
done
echo "Compile elapsed: $((SECONDS - start)) s (${#bids[@]} platforms)"

if [[ "${#failed[@]}" -ne 0 ]]; then
    echo "Failed platforms (${#failed[@]}): ${failed[*]}" >&2
    exit 1
fi
