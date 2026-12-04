# Compile checks and integration tests

The GitHub Actions **Compile** job runs the 20 distinct hvisor build targets
listed in `compile-bids.txt`. It builds them sequentially in one workspace,
retains the per-architecture target cache for the duration of the job, and
reports every failed BID together. The runner discards the workspace after the
job. Build-only targets report through **Compile**.

Jenkins runs the linter, license checker, and integration jobs for the BIDs
with a `tests` entry in `ci.yaml`. Each integration job builds in its own
workspace and publishes its existing BID check and logs. The Asterinas test
variant uses the same hvisor compile target as `x86_64/qemu` and runs its own
integration tests. Adding an integration variant requires its effective
`arch/board` target to be present in `compile-bids.txt`. Keep
`resource_policy.json` priority entries within the enabled tests.

The compile check can run on Linux with the toolchain from
`rust-toolchain.toml`, Cargo binutils, GNU x86 binutils for the bootloader,
`dtc`, `mkimage` (from `u-boot-tools`), and Python venv support.

```bash
TERM=xterm bash jenkins/compile_platforms.sh
```

### Compare serial compilation on the two agents

On this experiment branch, the Actions compile check and the Jenkins
`Serial compile on Jenkins` stage run `jenkins/measure_compile.py` on the PR
head. Both start with an empty target directory and build the same 20 BIDs
one at a time with two Cargo jobs. Each prints a `CI_COMPILE_MEASUREMENT`
JSON record with the revision, toolchain, elapsed time, minimum sampled
available memory, swap growth and exit code. Dependency and toolchain setup
are outside the compile timer and included in the job duration.

The Jenkins build parameter `COMPARE_JENKINS_COMPILE` selects the placement
to measure. By default, Jenkins goes directly to the five integration jobs
while Actions compiles. With the parameter enabled, Jenkins compiles before
integration. Actions still supplies an independent
measurement on the same source. Compare paired successful runs on the same
revision and record queue delay, Jenkins executor occupancy and time until
the relevant checks complete. Include failed runs when reporting reliability.

### Calibrate three integration slots

Use **Build with Parameters** on the same revision for each run. Leave
`COMPARE_JENKINS_COMPILE` disabled and finish each run before starting the next.

1. Select `Default` to measure the checked-in two-slot, 10 GiB pilot.
2. Select `3 slots / 10 GiB` to measure the effect of adding a slot.
3. Select `3 slots / 8 GiB` to test the lower startup threshold. Collect two
   successful runs with startup effective available memory between 8 and
   8.5 GiB to validate operation near the threshold.

Each three-slot run uses the checked-in Cargo job count and memory protection
settings, with a pilot for that run. The build archives the applied policy as
`policy.json` with the resource and result reports. Confirm that the three-slot
runs reach `peak_active=3` and that all five BIDs pass. Compare integration time,
minimum available memory, swap growth, dispatch pauses, and new OOM or Jenkins
restart events. Include board retries in the elapsed time and record them
separately.

Jenkins workers take integration BIDs from a workspace-local rolling queue.
A slot covers preparation, compilation, testing, and archiving because QEMU's
`make ci-run` can also invoke compilation.

```mermaid
flowchart TD
    PR[PR trigger / approved build] --> SC[Checkout exact revision]
    SC --> LIN[Linter]
    LIN --> LIC[License checker]
    LIC --> RES[Read resources and choose profile]
    RES --> Q[Configured integration BID queue]
    Q --> SLOT{Slot free and memory sufficient?}
    SLOT -->|Wait| SLOT
    SLOT -->|Admit a BID| WS[Isolated cell workspace]
    WS --> BUILD[Kconfig, DTB as needed, release build]
    BUILD --> TOOL[Build in-tree hvisor-tool and driver]
    TOOL --> MODE{Test mode}
    MODE -->|QEMU| QEMU[Prepare rootfs and run ci_runner]
    MODE -->|Board| BOARD[TFTP, U-Boot, Zone0, network and Zone1]
    QEMU --> LOG[Archive cell result]
    BOARD --> LOG
    BUILD -. Failure .-> LOG
    TOOL -. Failure .-> LOG
    LOG --> CHECK[Publish independent BID check and release slot]
    CHECK --> MORE{More BIDs?}
    MORE -->|Yes| SLOT
    MORE -->|No| RESULTS[Aggregate all checks and resource evidence]
    SLOT -. Resource timeout .-> RESULTS
    WATCH[Foreground resource monitor] -. Observations .-> SLOT
    WATCH -. Metrics .-> RESULTS
    RESULTS --> SUCCESS{All original checks passed?}
    SUCCESS -->|Yes| PASS[CI SUCCESS]
    SUCCESS -->|No| FAIL[CI FAILURE / ABORTED]
```

## First rollout and tuning

`resource_policy.json` deliberately starts with an **unvalidated** pilot:
two active cells, two Cargo jobs per cell, and serial Make / Kbuild
(`MAKEFLAGS=-j1`). This is a calibration starting point, not a proven safe
capacity. Ordinary PRs run the configured integration jobs automatically.

* Start the initial pilot on the current single-executor CI node when
  effective available RAM reaches `pilot_profile.min_start_available_mib`.
  Linux `MemAvailable` is further bounded by any readable finite cgroup-v2
  ancestor memory limit.
* Admission pauses below 4 GiB and resumes at 5 GiB. The sampler records
  pressure even while all slots are occupied. Startup and dispatch resource
  waits are bounded to five minutes. If memory does not recover,
  or the monitor detects a new cgroup OOM kill or changed Jenkins service
  identity, stop new dispatch; incomplete BIDs are not marked successful.
  Work already admitted can finish its normal test cleanup.
* The 3 GiB reserve is a tuning target, not an operating-system-enforced
  memory limit. Existing Swap is observed, not enlarged as part of CI.
* Once the first full run is safe, trial 3 cells x 2 jobs, then 4 x 2 only
  if the previous samples leave sufficient margin. If CPU remains idle
  and memory permits, trial 3 jobs at the already-safe cell count.
  If 2 x 2 proves unsafe, use 1 x 1 as the next explicit calibration trial.
  Change one dimension at a time in the isolated CI revision (keep
  `validated_profiles` empty for an explicit pilot trial); never automatically
  promote a pilot during a normal build.
* For each candidate record total build duration, minimum effective available
  memory (at least 3 GiB targeted), swap activity, service identity/restarts,
  kernel OOM evidence, and all integration results. The four QEMU paths and
  Phytium-Pi board cases must pass along with linter and license checker.
  Confirm the final profile with two complete successful builds.
* Enter only measured, reviewed profiles into `validated_profiles`, for example:

  ```json
  {
    "name": "example-only",
    "slots": 2,
    "cargo_jobs": 2,
    "min_start_available_mib": 11000,
    "duration_seconds": 600,
    "successful_runs": 2
  }
  ```

  The numbers above are illustrative, **not measurement results**. Use the larger
  of the measured suggested startup thresholds from the two runs. The resource
  summary suggests reserve + 125% of the worst observed drop from preflight
  available memory (with the resume threshold as a floor). The scheduler
  selects the fastest eligible validated profile, or a validated smaller
  fallback if memory is insufficient. Once validated profiles exist, it never
  falls back to an unvalidated pilot on its own.

The bound is per top-level Pipeline run. The current CI host has one
executor; keep the existing cross-build admission policy. If multiple
top-level builds or independent agents share that host in the future,
review a host-wide resource gate or dedicated build-agent isolation first.
The dispatcher cannot guarantee that arbitrary external memory spikes
or single-process allocation bursts will never cause host OOM.

## Build evidence

The integration stage archives `.jenkins/ci-resources/<build-number>/` before
workspace cleanup:

* `bids.json`: integration BID inventory for the run.
* `state.json` and `results.json`: selected profile, pending/active state,
  per-BID results, duration and observed maximum active cells.
* `metrics.jsonl`: five-second observations of host memory, effective
  cgroup headroom, swap, CPU, memory pressure (PSI, when available),
  cgroup memory/OOM events and Jenkins service identity (when readable).
* `resource-summary.json`: low water mark, observed peak demand, suggested
  startup threshold, and any observed resource incident.

A controller killed by OOM may not be able to archive its own workspace.
For calibration builds obtain an independent, read-only host observation and
the administrator's kernel/systemd journal for the build interval. Missing
optional cgroup or service fields are not proof of the absence of host OOM.
The suspected OOM in PR #452 build #2 remains unconfirmed until Linux logs
are available; existing PR #451 OOM evidence is separate.

## Local regression tests (no CI server or board required)

```bash
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=jenkins python3 -m unittest discover -s jenkins/tests -v
```

These tests exercise real lock contention, rolling refill, all 21 BIDs,
check inventory, memory hysteresis and timeout, failure/abort, resource
observation and reviewed profile selection. The CLI lifecycle test feeds a
fixed Linux memory sample on any host that supports `flock`. Board and QEMU
verification still runs on the Jenkins node.
