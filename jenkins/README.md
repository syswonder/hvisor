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
`resource_policy.json` priority entries within the configured tests.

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
    MODE -->|SEAWAY| FIT[Package the FIT and Zone 1 archive]
    FIT --> LEASE[Acquire board resources]
    MODE -->|QEMU| QEMU[Prepare rootfs and run ci_runner]
    MODE -->|Board| LEASE
    LEASE --> BOARD[Boot via U-Boot and run configured board cases]
    BOARD --> OFF[Close serial, power off and release resources]
    QEMU --> CONSOLE[Check console severity]
    OFF --> CONSOLE
    CONSOLE --> LOG[Archive cell result]
    BUILD -. Failure .-> LOG
    TOOL -. Failure .-> LOG
    FIT -. Failure .-> LOG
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
deploy directories through serial close and power-off. The board runner
checks ownership for consoles and relay channels listed under
`boards` in `ci.yaml`. A job using another serial alias for a reserved
relay channel still needs the registered board ID and an allowed BID.
The per-pulse relay
lock still serializes port I/O across different channels.

Workers claim their integration slot first. They acquire lease resources in
sorted order with a shared five-minute wait limit. Lease holders do not
claim slots or other board leases. SIGTERM and SIGINT unwind the board
runner and release acquired locks. File locks also close when their process
exits. Concurrent jobs on the same host must use the same lease directory.

## SEAWAY RK3588 Linux guests

`aarch64/rk3588-seaway` builds the checkout for `aarch64/rk3588`. This
job runs `zone0_start`, `login`, `network_and_trans` and `zone1_start` in
one lease. The manual `-smoke` job stops after login. CI needs the Rust LLVM tools,
`u-boot-tools`, `device-tree-compiler`, `fuser` and the board wiring in
`ci.yaml`. CH3 powers SEAWAY and the Phytium-Pi Jenkins entry is
commented out. Close any interactive serial session before using CH3.

Connect GMAC0 to the TFTP network and leave the USB download cable
disconnected so CH3 can cut power. On a normal cold boot, U-Boot loads
`rk-kernel.dtb` from the Rockchip resource in the installed `boot` FIT.
Check for `RESC: 'boot'` and `ethernet@fe1b0000` in the serial log.
The runner stops before PHY writes if U-Boot reports recovery mode or
`Net: No ethernet found.`

For maintenance, set `boards.rk3588-seaway.power_cycle_allowed` to
`false` and provide a `maintenance_reason`. The integration queue skips
the board job and the runner rejects both FIT jobs before relay access.
Leases serialize access, but older checkouts may still assign CH3 to
Phytium-Pi. Retire those jobs before sharing this relay with other branches.

Provision the following inputs under the SEAWAY asset directory in
`ci.yaml`. Jenkins needs read access and permission to execute Kbuild tools.

- Keep the NJ V10 `root.dtb` extracted from the original FIT at index 1.
- Use the SEAWAY SDK `dual/Image` and its prepared ARM64 module build tree
  at `dual/kdir` (Linux `5.10.160-g34c5b51e3e3c-dirty`). Include generated
  headers, `Module.symvers`, `scripts/module.lds` and the host build tools.
  The original on-board kernel has a different module ABI.
- Install the pinned ARM64 `dual/Image-zone1` with its built-in BusyBox
  initramfs. Its init mounts procfs, sysfs and devtmpfs and starts a shell
  on `/dev/hvc0`. It requires no disk image.

`rk3588_fit.py` checks the three SHA-256 pins and both memory reservations.
It extracts the raw payload from the release ELF, bundles it with Linux
and a copy of the DTB, then compares all three extracted FIT components
with their inputs. Only the copy gets the build marker and the disabled
ITS, PCIe and GPU nodes listed in `tftp_fit.disable_nodes`. The stock
device tree exposes MMIO outside the current Zone 0 mapping.

Under the lease, the runner serves the FIT in a temporary subdirectory
of `tftp_dir`, directly below the TFTP root. On this NJ V10, U-Boot
selects GMAC0 (`ethernet@fe1b0000`, Linux `eth1`) but uses the wrong PHY
reset pin. The runner checks the GPIO configuration and releases GPIO1_A6
with masked, volatile writes. It uses RAM only for the FIT and leaves the
saved U-Boot environment intact.

Zone 0 checks the route and pings the CI host over `eth1`. BusyBox TFTP
retrieves `zone1.tgz` from the same per-run directory as the FIT. The
runner verifies SHA-256 before unpacking it under `/run`. The archive
contains the current checkout's CLI and driver, guest kernel, serial
helper and CI copies of the RK3588 JSON and DTB. These copies use CPUs
2 and 3, RAM at `0x50000000..0x74ffffff` and one virtio console.
The check requires a running `linux2` row, a new PTY, the matching build
marker in the guest DTB and successful commands in the inner shell.
See `logs/deploy_ping.log` and `logs/zone1_inner_serial.log`.

If U-Boot downloads the FIT but Linux cannot resolve the server's MAC
address, check the RX counters and `/proc/interrupts` in the failure log.
The NJ V10 GMAC0 uses GIC INTIDs 258 (wake) and 259 (MAC). Zone 0 needs
both assigned in `platform/aarch64/rk3588/board.rs`.

A failed transfer, byte count or CRC32 check stops the run before
extraction. Compare `logs/rk3588-fit.json` and
`logs/aarch64__rk3588-seaway.log` to trace the checkout SHA, hvisor
digest and unique marker through U-Boot and the live Zone 0 device tree.
For a manual check of the preinstalled FIT, run
`sudo -E python3 jenkins/ci_runner.py --bid aarch64/rk3588-seaway-smoke`
on the node. This diagnostic stays outside the integration queue.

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
  enabled board cases must pass along with linter and license checker.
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

* `bids.json`: integration BIDs in the queue for the run.
* `maintenance-bids.json`: BIDs withheld because their board is in maintenance.
  Their priorities apply again when the boards return to the queue.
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
