"""Measure the same serial compile on the two Linux CI agents."""

import json
import os
import platform
import subprocess
import time
from pathlib import Path

from ci_resources import snapshot


def main() -> int:
    target = Path("target")
    if target.exists() and any(target.iterdir()):
        raise SystemExit(
            "Expected an empty target directory for the compile comparison"
        )
    env = {**os.environ, "CARGO_BUILD_JOBS": "2"}
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    rustc = subprocess.check_output(["rustc", "-V"], text=True).strip()
    first = snapshot()
    low = first["effective_available_mib"]
    swap_start = first["swap_used_mib"]
    swap_growth = 0
    started = time.monotonic()
    with subprocess.Popen(["bash", "jenkins/compile_platforms.sh"], env=env) as build:
        while True:
            try:
                build.wait(timeout=1)
            except subprocess.TimeoutExpired:
                pass
            sample = snapshot()
            low = min(low, sample["effective_available_mib"])
            if swap_start is not None and sample["swap_used_mib"] is not None:
                swap_growth = max(swap_growth, sample["swap_used_mib"] - swap_start)
            if build.returncode is not None:
                break
    report = {
        "commit": revision,
        "arch": platform.machine(),
        "rustc": rustc,
        "cargo_jobs": int(env["CARGO_BUILD_JOBS"]),
        "elapsed_seconds": round(time.monotonic() - started, 2),
        "start_available_mib": first["effective_available_mib"],
        "min_available_mib": low,
        "max_swap_increase_mib": swap_growth if swap_start is not None else None,
        "exit_code": build.returncode,
    }
    print("CI_COMPILE_MEASUREMENT", json.dumps(report), flush=True)
    return build.returncode


if __name__ == "__main__":
    raise SystemExit(main())
