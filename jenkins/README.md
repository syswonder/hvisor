# Compile checks and integration tests

GitHub Actions runs **Compile** alongside Jenkins integration on PR updates.
It discovers each `platform/<arch>/<board>/kconfig/defconfig` and runs
`cargo check` sequentially in one workspace with two Cargo jobs. It reuses the
per-architecture target cache and reports all failed BIDs together. Linking,
DTB generation and packaging take place in the integration jobs that need the
resulting files.

Jenkins runs the linter, license checker, and integration jobs for the BIDs
with a `tests` entry in `ci.yaml`. Each integration job builds in its own
workspace and publishes its existing BID check and logs. The Asterinas test
variant uses the same hvisor compile target as `x86_64/qemu` and runs its own
integration tests. Adding an integration variant requires a defconfig for
its effective `arch/board` target. Keep
`resource_policy.json` priority entries within the enabled tests.

A QEMU test can select its image preparation with `tests.prepare_method` in
`ci.yaml`. The default `mount` uses `prepare.sh` to populate the mounted
image. The `debugfs` method uses `prepare_ext4.sh` to update and verify a
copy of the ext4 image without mounting it. Both methods use the platform and
kernel directory configured for the test.

The compile check can run on Linux with the toolchain from
`rust-toolchain.toml`, Make, a host C toolchain and Python venv support.

```bash
TERM=xterm bash jenkins/compile_platforms.sh
```

Jenkins workers take integration BIDs from a workspace-local rolling queue.
A slot covers preparation, compilation, testing, and archiving because QEMU's
`make ci-run` can also invoke compilation.

```mermaid
flowchart TD
    PR[PR trigger / approved build] --> COMPILE[GitHub Actions serial compile checks]
    PR --> SC[Jenkins checkout]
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
    MODE -->|Board| LEASE[Acquire board resources]
    LEASE --> BOARD[TFTP, U-Boot, Zone0, network and Zone1]
    BOARD --> OFF[Close serial, power off and release resources]
    QEMU --> CONSOLE[Check console severity]
    OFF --> CONSOLE
    CONSOLE --> LOG[Archive cell result]
    BUILD -. Failure .-> LOG
    TOOL -. Failure .-> LOG
    LOG --> CHECK[Publish independent BID check and release slot]
    CHECK --> MORE{More BIDs?}
    MORE -->|Yes| SLOT
    MORE -->|No| RESULTS[Aggregate all checks and resource evidence]
    SLOT -. Resource timeout .-> RESULTS
    WATCH[Foreground resource monitor] -. Observations .-> SLOT
    WATCH -. Metrics .-> RESULTS
    RESULTS --> SUCCESS{All Jenkins checks passed?}
    SUCCESS -->|Yes| PASS[Jenkins success]
    SUCCESS -->|No| FAIL[Jenkins failure / aborted]
```

## Board resources

The board runner takes host-wide file locks under `/run/lock/hvisor-ci`
before writing TFTP files, opening the console or using the relay. The lease
covers the board identity, resolved console device, relay channel and shared
deploy directories through serial close and power-off. The per-pulse relay
lock still serializes port I/O across different channels.

Workers claim their integration slot first. They acquire lease resources in
sorted order with a shared five-minute wait limit. Lease holders do not
claim slots or other board leases. SIGTERM and SIGINT unwind the board
runner and release acquired locks. File locks also close when their process
exits. Concurrent jobs on the same host must use the same lease directory.

## QEMU GICv3 images

The GICv3 job writes the management tool, matching kernel module, Zone 1
kernel, device tree, configuration, boot script and console relay to the
ext4 image with `debugfs` from `e2fsprogs`. Jenkins runs this preparation without mounting
the image. It stages the prepared Zone 0 kernel and root disk from
`TEST_IMG_BASE`.

With a platform configuration that uses `/dev/vdb` for the Zone 1 backend,
also stage `image/virtdisk/rootfs2.ext4`. The CI preparation can recover the
second disk from `/root/rootfs2.ext4` in an existing Zone 0 image. QEMU
attaches the second disk through the platform's device arguments.

## First rollout and tuning

`resource_policy.json` uses a pilot with three active cells, two Cargo jobs per
cell, and serial Make / Kbuild (`MAKEFLAGS=-j1`). Ordinary PRs run the
configured integration jobs automatically.

* Start the initial pilot on the current single-executor CI node with at
  least 10 GiB effective available RAM. Linux `MemAvailable` is further
  bounded by any readable finite cgroup-v2 ancestor memory limit.
* Admission pauses below 4 GiB and resumes at 5 GiB. The sampler records
  pressure even while all slots are occupied. Startup and dispatch resource
  waits are bounded to five minutes. If memory does not recover,
  or the monitor detects a new cgroup OOM kill or changed Jenkins service
  identity, stop new dispatch; incomplete BIDs are not marked successful.
  Work already admitted can finish its normal test cleanup.
* The 3 GiB reserve is a tuning target, not an operating-system-enforced
  memory limit. Existing Swap is observed, not enlarged as part of CI.
* Use the three-slot samples to decide whether to trial 4 cells x 2 jobs.
  If CPU remains idle and memory permits, trial 3 jobs at the already-safe
  cell count. If 3 x 2 proves unsafe, trial 2 x 2 before trying 1 x 1.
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

Use a Python environment with `PyYAML` and `pyserial` installed.

```bash
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=jenkins python3 -m unittest discover -s jenkins/tests -v
```

These tests exercise real lock contention, rolling refill, platform discovery,
check inventory, memory hysteresis and timeout, failure/abort, resource
observation and reviewed profile selection. The CLI lifecycle test feeds a
fixed Linux memory sample on any host that supports `flock`. Board and QEMU
verification still runs on the Jenkins node.

## Zone 1 console and log checks

Use `tests.cases` in `ci.yaml` to select the existing test cases for a BID.
The platform's `scripts/boot_zone1.sh` (or its existing test variant) still
brings up the guest. The runner identifies the new VirtIO PTY from Zone 0,
then uses `check_serial.sh --relay` to send commands and collect their output
through the same terminal connection as Zone 0. `tests.zone1_commands` adds
single-line shell commands for that BID. `tests.zone1_name` defaults to
`linux2`, and `tests.zone1_boot_timeout` controls the shell readiness wait.
The relay writes each command as a complete line. The Asterinas test requires
both exit status zero and the guest's regression success message.

During Zone 0 login, the board runner retries a read-only `command -v` probe
once if the serial reply times out. A missing tool or a second timeout fails
the case. This retry does not apply to Zone 1 commands.

Each runtime BID records its Zone 0 and Zone 1 console output in
`logs/<arch>__<board>.log`. Jenkins runs the **Check console log** stage after
the test runner exits and archives the log even when the tests or check fail.
The check reports WARN lines and fails on ERROR, CRIT, kernel panic, Oops
or BUG markers. Run the same check on an archived log from its workspace.

```sh
python3 jenkins/check_log_severity.py --bid aarch64/qemu-gicv3
```
