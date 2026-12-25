#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import ipaddress
import os
import re
import shlex
import signal
import socket
import subprocess
import time
from collections.abc import Callable
from contextlib import ExitStack
from pathlib import Path
from typing import Any

from board_flow import (
    board_login,
    board_network_and_trans,
    board_power_off,
    board_zone1_start,
    boot_board_zone0_with_retry,
    close_board_terminal,
    deploy_board_boot_files,
    get_board_terminal,
    logs_dir,
    release_logs_ownership,
)
from board_lease import board_lease, check_board_binding
from ci_config import get_bid_entry, load_ci, parse_bid
from rk3588_fit import publish_fit
from terminal import Terminal, TerminalCommandError, TerminalTimeoutError

CaseFunc = Callable[[dict[str, Any], Terminal | None], int]


def platform_board(board: str, configured: str = "") -> str:
    return configured.strip() or board


def wait_qemu_socket(path: str, timeout: float = 30.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if Path(path).exists():
            try:
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.settimeout(0.5)
                sock.connect(path)
                sock.close()
                return
            except OSError:
                pass
        time.sleep(0.2)
    raise SystemExit(f"qemu socket not ready: {path}")


def terminate_managed_process(cfg: dict[str, Any]) -> None:
    proc = cfg.get("_managed_proc")
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=5.0)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def zone_list_shows_running(output: str, zone_name: str = "linux2") -> None:
    """hvisor-tool zone list returns zone count as exit code; validate output instead."""
    for line in output.splitlines():
        columns = [column.strip() for column in line.strip().strip("|").split("|")]
        if len(columns) == 4 and columns[2] == zone_name and columns[3] == "running":
            return
    raise TerminalCommandError(
        f"zone list missing running {zone_name!r}:\n{output.strip()}"
    )


def run_and_print_quiet(
    term: Terminal,
    command: str,
    quiet_seconds: float = 1.0,
    max_duration: float = 30.0,
    check_exit: bool = True,
) -> tuple[str, int]:
    output, rc = term.run_until_quiet_with_status(
        command,
        quiet_seconds=quiet_seconds,
        max_duration=max_duration,
    )
    if output:
        print(output, end="", flush=True)
    if check_exit and rc != 0:
        raise TerminalCommandError(f"command failed with rc={rc}: {command}")
    return output, rc


def run_and_print_quiet_raw(
    term: Terminal,
    command: str,
    quiet_seconds: float = 1.0,
    max_duration: float = 30.0,
) -> str:
    output = term.send_until_quiet(
        command,
        quiet_seconds=quiet_seconds,
        max_duration=max_duration,
    )
    if output:
        print(output, end="", flush=True)
    return output


def read_and_print_until_quiet(
    term: Terminal,
    quiet_seconds: float = 3.0,
    max_duration: float = 120.0,
) -> str:
    output = term.read_until_quiet(
        quiet_seconds=quiet_seconds,
        max_duration=max_duration,
    )
    if output:
        print(output, end="", flush=True)
    return output


def run_and_print_send_only(
    term: Terminal,
    command: str,
    read_duration: float = 0.5,
) -> str:
    output = term.send_and_drain(command, read_duration=read_duration)
    if output:
        print(output, end="", flush=True)
    return output


def resolve_staging_dir(raw: str, arch: str, board: str) -> str:
    base = (raw or "/home/light/ci_deploy").rstrip("/")
    suffix = f"{arch}__{board.replace('/', '__')}"
    if base.endswith(suffix):
        return base
    return f"{base}/{suffix}"


def zone0_start(cfg: dict[str, Any], term: Terminal | None) -> int:
    print("————————————————\ncase: zone0_start\n————————————————\n", flush=True)
    if cfg["mode"] == "qemu":
        cmd = [
            "make",
            f"ARCH={cfg['arch']}",
            f"BOARD={cfg['board']}",
            "MODE=release",
            "ci-run",
        ]
        if cfg["bid"] == "x86_64/qemu_asterinas":
            cmd.append("zone1_rootfs=$(image_dir)/virtdisk/asterinas_zone1.img")
        env = os.environ.copy()
        env["BID"] = ""
        proc = subprocess.Popen(
            cmd, cwd=cfg["workspace"], start_new_session=True, env=env
        )
        cfg["_managed_proc"] = proc
        wait_qemu_socket(cfg["socket_path"], timeout=30.0)
        with build_terminal(cfg) as qemu_term:
            bid = cfg["bid"]
            if bid == "aarch64/qemu-gicv3":
                uboot = str(cfg.get("uboot_cmd", "")).strip()
                if uboot:
                    _ = read_and_print_until_quiet(
                        qemu_term,
                        quiet_seconds=3.0,
                        max_duration=10.0,
                    )
                    qemu_term.send(uboot)
            if bid in ("x86_64/qemu", "x86_64/qemu_asterinas"):
                time.sleep(10.0)
            _ = read_and_print_until_quiet(
                qemu_term,
                quiet_seconds=5,
                max_duration=180.0,
            )
        return 0
    if cfg["mode"] == "board":
        log_name = "zone0_console.log"
        if cfg.get("boot_source") in ("local_fit", "tftp_fit"):
            log_name = cfg["bid"].replace("/", "__") + ".log"
        log_path = logs_dir(cfg) / log_name
        log_path.write_text("", encoding="utf-8")
        board_term = build_terminal(cfg, log_path)
        board_term.open()
        cfg["_board_term"] = board_term
        boot_board_zone0_with_retry(cfg, board_term)
        return 0
    return 0


def login(cfg: dict[str, Any], term: Terminal | None) -> int:
    print("————————————————\ncase: login\n————————————————\n", flush=True)
    if cfg["mode"] != "board":
        print("[login] skipped (not board mode)", flush=True)
        return 0
    if term is None:
        raise SystemExit("terminal backend is required")
    return board_login(cfg, term)


def network_and_trans(cfg: dict[str, Any], term: Terminal | None) -> int:
    print("————————————————\ncase: network_and_trans\n————————————————\n", flush=True)
    if cfg["mode"] != "board":
        print("[network_and_trans] skipped (not board mode)", flush=True)
        return 0
    if term is None:
        raise SystemExit("terminal backend is required")
    return board_network_and_trans(cfg, term)


def zone1_start(cfg: dict[str, Any], term: Terminal | None) -> int:
    print("————————————————\ncase: zone1_start\n————————————————\n", flush=True)
    if cfg["mode"] == "board":
        if term is None:
            raise SystemExit("terminal backend is required")
        return board_zone1_start(cfg, term)
    if term is None:
        raise SystemExit("terminal backend is required")
    _, _ = run_and_print_quiet(term, "cd /root", quiet_seconds=1.0, max_duration=15.0)
    # Hypervisor boot logs share the serial stream with the shell and can
    # split a command status marker. Verify startup with the zone list below.
    run_and_print_quiet_raw(
        term,
        "./boot_zone1.sh",
        quiet_seconds=15,
        max_duration=120.0,
    )
    zone_list_out, _ = run_and_print_quiet(
        term,
        "./hvisor zone list",
        quiet_seconds=1.0,
        max_duration=15.0,
        check_exit=False,
    )
    zone_list_shows_running(zone_list_out, str(cfg.get("zone1_name", "linux2")))
    if cfg["arch"] != "x86_64":
        _ = run_and_print_quiet_raw(
            term, "script /dev/null", quiet_seconds=1.0, max_duration=15.0
        )
    pts_output, _ = run_and_print_quiet(
        term, "ls -1 /dev/pts/[0-9]*", quiet_seconds=1.0, max_duration=15.0
    )
    pts_numbers = sorted(
        int(match) for match in re.findall(r"/dev/pts/(\d+)", pts_output)
    )
    if not pts_numbers:
        raise TerminalCommandError(
            "failed to find numeric pts from 'ls -1 /dev/pts/[0-9]*'"
        )
    max_pts = pts_numbers[-1]
    _ = run_and_print_send_only(term, f"screen /dev/pts/{max_pts}", read_duration=20.0)
    _ = run_and_print_send_only(term, "\n", read_duration=2.0)
    print("zone1_started successfully", flush=True)
    return 0


def x86_qemu_zone1_regression(cfg: dict[str, Any], term: Terminal | None) -> int:
    if term is None:
        raise SystemExit("terminal backend is required")
    iterations = int(cfg.get("zone1_iterations", 1))
    boot_timeout = float(cfg.get("zone1_boot_timeout", 60.0))
    io_timeout = float(cfg.get("zone1_io_timeout", 120.0))
    io_size_mb = int(cfg.get("zone1_io_size_mb", 100))
    if min(iterations, boot_timeout, io_timeout, io_size_mb) <= 0:
        raise TerminalCommandError(
            "zone1 iteration count, timeouts and I/O size must be positive"
        )

    digest = hashlib.sha256()
    for _ in range(io_size_mb):
        digest.update(bytes(1024 * 1024))
    # Write on the root disk, not /tmp (which could be tmpfs). Direct I/O
    # exercises virtio completions even when the guest page cache is warm.
    io_script = (
        "set -eu; "
        'test "$(id -u)" = 0; test "$(uname -m)" = x86_64; '
        "test ! -e /dev/hvisor; "
        "grep -Eq '^/dev/(vda|root) / ext4 ' /proc/mounts; "
        "file=$(mktemp /ci-zone1-io.XXXXXX); "
        "trap 'rm -f \"$file\"' EXIT; "
        f'dd if=/dev/zero of="$file" bs=1M count={io_size_mb} oflag=direct conv=fsync; '
        f'actual=$(dd if="$file" bs=1M count={io_size_mb} iflag=direct | sha256sum); '
        'printf "%s\\n" "$actual"; '
        f'test "${{actual%% *}}" = {digest.hexdigest()}; '
        'rm -f "$file"; sync'
    )

    def checked_run(command: str, timeout: float = 30.0) -> str:
        rc, output = term.run("x86_zone1", command, timeout=timeout)
        if rc != 0:
            raise TerminalCommandError(
                f"zone1 regression command failed with rc={rc}: {command}"
            )
        return output

    checked_run("cd /root")
    checked_run(
        "test -b /dev/vdb && test -w /dev/vdb && ! grep -q '^/dev/vdb ' /proc/mounts"
    )
    before_pts = set(re.findall(r"/dev/pts/\d+", checked_run("ls -1 /dev/pts/[0-9]*")))
    pts = ""
    for iteration in range(1, iterations + 1):
        print(f"[x86 zone1] iteration {iteration}/{iterations}", flush=True)
        offset = term.offset()
        attached = False
        try:
            if iteration == 1:
                checked_run("./boot_zone1.sh", timeout=120.0)
                after_pts = set(
                    re.findall(r"/dev/pts/\d+", checked_run("ls -1 /dev/pts/[0-9]*"))
                )
                new_pts = after_pts - before_pts
                if len(new_pts) != 1:
                    raise TerminalCommandError(
                        f"expected one new zone1 console, got {sorted(new_pts)}"
                    )
                pts = new_pts.pop()
            else:
                checked_run("./hvisor zone start zone1_linux.json", timeout=30.0)

            _, listing = term.run("zone_list", "./hvisor zone list", timeout=15.0)
            zone_list_shows_running(listing, str(cfg.get("zone1_name", "linux2")))

            # Use Ctrl-T for screen so QEMU's Ctrl-A escape cannot swallow
            # detach. Keep an offset from before attaching to retain the prompt.
            prompt_offset = term.offset()
            term.send(f"screen -S hvisor-ci-zone1 -e '^Tt' {pts}")
            attached = True
            term.send("")
            if not term.wait_pattern(
                r"(?m)root@(?!zone0:)[^\r\n]*[#$][ \t]*$",
                timeout=boot_timeout,
                from_offset=prompt_offset,
            ):
                raise TerminalTimeoutError("zone1 did not reach a root shell")

            # A prompt alone is insufficient: require a fresh command status
            # marker, then require disk I/O to finish with the expected hash.
            checked_run(
                'test "$(uname -m)" = x86_64 && test ! -e /dev/hvisor',
                timeout=boot_timeout,
            )
            checked_run("sh -c " + shlex.quote(io_script), timeout=io_timeout)
            detach_offset = term.offset()
            term.backend.write(b"\x14d")
            if not term.wait_pattern(
                r"(?m)root@zone0:[^\r\n]*[#$][ \t]*$",
                timeout=15.0,
                from_offset=detach_offset,
            ):
                raise TerminalTimeoutError(
                    "failed to return to zone0 after screen detach"
                )
            attached = False
            checked_run("test -c /dev/hvisor", timeout=15.0)
            # A detached screen keeps reading the PTY. Close it before the
            # next boot so two screen sessions cannot steal each other's data.
            checked_run("screen -S hvisor-ci-zone1 -X quit", timeout=15.0)
            if iteration < iterations:
                checked_run("./hvisor zone shutdown -id 1", timeout=30.0)
            print(f"[x86 zone1] iteration {iteration} passed", flush=True)
        finally:
            if attached:
                try:
                    term.backend.write(b"\x14d")
                except OSError as exc:
                    print(f"[x86 zone1] could not detach console: {exc}", flush=True)
            path = logs_dir(cfg) / f"x86_zone1_iteration_{iteration}.log"
            path.write_text(term.tail_since(offset), encoding="utf-8")
            print(f"[x86 zone1] saved {path}", flush=True)

    print("zone1_started successfully; console and disk regression passed", flush=True)
    return 0


def asterinas_zone1_regression(cfg: dict[str, Any], term: Terminal | None) -> int:
    print(
        "————————————————\ncase: asterinas_zone1_regression\n————————————————\n",
        flush=True,
    )
    if term is None:
        raise SystemExit("terminal backend is required")

    rc, _ = term.run(
        "asterinas_disk",
        "test -b /dev/vdb && test -w /dev/vdb && ! grep -q '^/dev/vdb ' /proc/mounts",
        timeout=30.0,
    )
    if rc != 0:
        raise TerminalCommandError(
            "Zone 1 backing disk /dev/vdb is unavailable or mounted"
        )

    _, _ = run_and_print_quiet(term, "cd /root", quiet_seconds=1.0, max_duration=15.0)
    _, _ = run_and_print_quiet(
        term,
        "cat boot_zone1_asterinas.sh",
        quiet_seconds=1.0,
        max_duration=15.0,
    )
    _, _ = run_and_print_quiet(
        term,
        "bash boot_zone1_asterinas.sh",
        quiet_seconds=15,
        max_duration=45.0,
    )
    zone_list_out, _ = run_and_print_quiet(
        term,
        "./hvisor zone list",
        quiet_seconds=1.0,
        max_duration=15.0,
        check_exit=False,
    )
    zone_list_shows_running(zone_list_out, "asterinas")

    pts_output, _ = run_and_print_quiet(
        term,
        "ls -1 /dev/pts/[0-9]*",
        quiet_seconds=1.0,
        max_duration=15.0,
    )
    pts_numbers = sorted(
        int(match) for match in re.findall(r"/dev/pts/(\d+)", pts_output)
    )
    if not pts_numbers:
        raise TerminalCommandError(
            "failed to find numeric pts from 'ls -1 /dev/pts/[0-9]*'"
        )
    max_pts = pts_numbers[-1]

    _ = run_and_print_send_only(term, f"screen /dev/pts/{max_pts}", read_duration=20.0)
    _ = read_and_print_until_quiet(term, quiet_seconds=3.0, max_duration=30.0)

    regression_marker = "__HV_REGRESSION_RC_"
    term.send_one_by_one(f"/test/run_regression_test.sh; echo {regression_marker}$?")
    output = ""
    deadline = time.monotonic() + 900.0
    while time.monotonic() < deadline:
        chunk = term.read_for(duration=2.0)
        if not chunk:
            continue
        output += chunk
        print(chunk, end="", flush=True)

        rc_match = re.search(re.escape(regression_marker) + r"(\d+)", output)
        if rc_match is not None and rc_match.group(1) != "0":
            raise TerminalCommandError(
                f"Asterinas regression exited with rc={rc_match.group(1)}"
            )
        if rc_match is not None and "All regression tests passed" in output:
            break
    if "All regression tests passed" not in output:
        raise TerminalCommandError("Asterinas regression completion marker not found")

    # Ctrl-A d detaches from GNU screen; Ctrl-A Ctrl-A d is not a detach.
    term.backend.write(b"\x01d")
    time.sleep(1.0)
    term.backend.write(b"\r")
    detach_output = read_and_print_until_quiet(
        term, quiet_seconds=2.0, max_duration=10.0
    )
    if "root@zone0" not in detach_output:
        raise TerminalCommandError("failed to return to zone0 after screen detach")
    print("asterinas_zone1_regression_passed", flush=True)
    return 0


CASE_HANDLERS: dict[str, CaseFunc] = {
    "zone0_start": zone0_start,
    "login": login,
    "network_and_trans": network_and_trans,
    "zone1_start": zone1_start,
    "x86_qemu_zone1_regression": x86_qemu_zone1_regression,
    "asterinas_zone1_regression": asterinas_zone1_regression,
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run BID test cases from jenkins/ci.yaml"
    )
    parser.add_argument("--bid", required=True, help="BID key in jenkins/ci.yaml")
    parser.add_argument(
        "--deploy-tftp", action="store_true", help="Publish boot files for a board run"
    )
    return parser.parse_args()


def load_runtime_config(args: argparse.Namespace) -> dict[str, Any]:
    ci = load_ci()
    bid_entry = get_bid_entry(ci, args.bid)
    tests = bid_entry["tests"]
    deploy = tests.get("deploy") or {}
    if not isinstance(deploy, dict):
        deploy = {}

    try:
        arch, bid_board = parse_bid(args.bid)
    except ValueError as exc:
        raise SystemExit(str(exc)) from exc
    board = platform_board(bid_board, bid_entry.get("platform_board", ""))
    mode = bid_entry.get("mode", "").strip()
    cases = bid_entry.get("cases", [])
    if not mode:
        raise SystemExit(
            f"incomplete config for bid '{args.bid}': tests.mode is required"
        )
    if not cases:
        raise SystemExit(f"no test cases configured for bid '{args.bid}'")

    boot_source = tests.get("boot_source", "tftp")
    power_serial = str(tests.get("power_serial") or "").strip()
    power_channel = tests.get("power_channel", 4)
    uboot_cmds = tests.get("uboot_cmds") or []
    local_fit = tests.get("local_fit") or {}
    if boot_source not in ("tftp", "local_fit", "tftp_fit"):
        raise SystemExit(f"{args.bid}: unknown boot_source {boot_source!r}")
    if boot_source in ("local_fit", "tftp_fit"):
        if mode != "board":
            raise SystemExit(f"{args.bid}: FIT boot requires board mode")
        channels = ("1", "2", "3", "4")
        if not power_serial or str(tests.get("power_channel")) not in channels:
            raise SystemExit(
                f"{args.bid}: configure the verified power_serial and power_channel"
            )
        if not tests.get("serial") or not tests.get("uboot_ready_pattern"):
            raise SystemExit(f"{args.bid}: configure the FIT serial console and prompt")
    if boot_source == "tftp_fit":
        fit = tests.get("tftp_fit") or {}
        if (arch, board) != ("aarch64", "rk3588") or cases != ["zone0_start", "login"]:
            raise SystemExit(
                f"{args.bid}: TFTP FIT requires RK3588 zone0_start and login"
            )
        for key in ("host_ip", "board_ip", "board_netmask"):
            default = "255.255.255.0" if key == "board_netmask" else ""
            try:
                ipaddress.IPv4Address(str(deploy.get(key, default)))
            except ValueError as exc:
                raise SystemExit(f"{args.bid}: invalid deploy.{key}") from exc
        if (
            not isinstance(fit, dict)
            or not isinstance(fit.get("release_phy_reset"), bool)
            or not isinstance(fit.get("disable_nodes"), list)
            or not re.fullmatch(r"ethernet@[0-9a-f]+", str(fit.get("ethact", "")))
            or not all(
                re.fullmatch(r"[0-9a-f]{64}", str(fit.get(k, "")))
                for k in ("kernel_sha256", "dtb_sha256")
            )
            or not all(
                tests.get(k)
                for k in (
                    "zone0_image",
                    "zone0_dtb",
                    "uboot_interrupt_pattern",
                    "uboot_autoboot_window",
                    "zone0_ready_pattern",
                )
            )
            or not Path(tests.get("tftp_dir") or "").is_absolute()
        ):
            raise SystemExit(f"{args.bid}: incomplete TFTP FIT configuration")
        if (
            not isinstance(uboot_cmds, list)
            or len(uboot_cmds) != 4
            or not all(isinstance(c, str) for c in uboot_cmds)
            or [c.partition(" ")[0] for c in uboot_cmds]
            != ["tftp", "crc32", "imxtract", "bootm"]
            or "{host_ip}:{fit_path}" not in uboot_cmds[0]
        ):
            raise SystemExit(
                f"{args.bid}: expected TFTP, CRC32, extract and boot commands"
            )
    if boot_source == "local_fit":
        if not isinstance(local_fit, dict) or not (
            re.fullmatch(r"/[A-Za-z0-9_./-]+", str(local_fit.get("path", "")))
            and re.fullmatch(r"[0-9a-f]{64}", str(local_fit.get("sha256", "")))
        ):
            raise SystemExit(f"{args.bid}: local_fit requires a path and SHA-256")
        if (
            not isinstance(uboot_cmds, list)
            or len(uboot_cmds) < 2
            or not all(
                isinstance(command, str) and command.strip() for command in uboot_cmds
            )
            or "{fit_path}" not in uboot_cmds[0]
            or not tests.get("uboot_interrupt_pattern")
        ):
            raise SystemExit(
                f"{args.bid}: configure local FIT U-Boot commands and interrupt pattern"
            )
        uboot_cmds = [
            command.replace("{fit_path}", local_fit["path"]) for command in uboot_cmds
        ]

    cell_root = Path.cwd()
    hvisor_tool_path = os.environ.get("HVISOR_TOOL_PATH", "").strip()
    if not hvisor_tool_path:
        hvisor_tool_path = str((cell_root / "hvisor-tool").resolve())
    elif not Path(hvisor_tool_path).is_absolute():
        hvisor_tool_path = str((cell_root / hvisor_tool_path).resolve())

    scp_tmp_dir = (
        str(deploy.get("scp_tmp_dir", "/tmp/ci_pull")).strip() or "/tmp/ci_pull"
    )
    uboot_step = float(tests.get("uboot_step_timeout", 0.0))
    uboot_prompt = float(tests.get("uboot_prompt_timeout", 60.0))
    if uboot_step <= 0:
        uboot_step = max(uboot_prompt, 60.0)

    kdir = Path(bid_entry["build_args"].get("KDIR", ""))
    zone0_dtbs = (
        [tests["zone0_dtb"]]
        if tests.get("zone0_dtb")
        else tests.get("zone0_dtbs") or []
    )
    return {
        "bid": args.bid,
        "arch": arch,
        "board": board,
        "mode": mode,
        "cases": cases,
        "boot_source": boot_source,
        "board_id": tests.get("board_id") or "",
        "boards": ci.get("boards") or {},
        "local_fit": local_fit,
        "tftp_fit": tests.get("tftp_fit"),
        "workspace": cell_root,
        "hvisor_tool_path": hvisor_tool_path,
        "socket_path": str((cell_root / ".qemu" / "qemu.sock").resolve()),
        "serial_port": str(tests.get("serial", "/dev/null")),
        "tftp_dir": str(
            tests.get("tftp_dir") or os.environ.get("TFTP_DIR", "/home/light/tftp")
        ),
        "zone0_image": str(tests.get("zone0_image") or kdir / "arch/arm64/boot/Image"),
        "zone0_dtbs": zone0_dtbs,
        "power_serial": power_serial,
        "power_channel": int(power_channel),
        "baudrate": int(tests.get("baudrate", 1500000)),
        "uboot_cmd": str(tests.get("uboot_cmd", "")).strip(),
        "uboot_cmds": uboot_cmds,
        "uboot_interrupt_pattern": str(tests.get("uboot_interrupt_pattern") or ""),
        "uboot_ready_pattern": str(tests.get("uboot_ready_pattern", "")).strip(),
        "uboot_prompt_timeout": uboot_prompt,
        "uboot_step_timeout": uboot_step,
        "uboot_autoboot_window": float(tests.get("uboot_autoboot_window", 0.0)),
        "zone0_ready_pattern": str(tests.get("zone0_ready_pattern", "")).strip(),
        "zone0_shell_timeout": float(tests.get("zone0_shell_timeout", 180.0)),
        "login_tools": tests.get("login_tools"),
        "zone1_iterations": int(tests.get("zone1_iterations", 1)),
        "zone1_boot_timeout": float(tests.get("zone1_boot_timeout", 60.0)),
        "zone1_io_timeout": float(tests.get("zone1_io_timeout", 120.0)),
        "zone1_io_size_mb": int(tests.get("zone1_io_size_mb", 100)),
        "board_ip": str(deploy.get("board_ip", "")).strip(),
        "board_iface": str(deploy.get("board_iface", "eth0")).strip(),
        "board_netmask": str(deploy.get("board_netmask", "255.255.255.0")).strip(),
        "host_ip": str(deploy.get("host_ip", "")).strip(),
        "host_user": str(deploy.get("host_user", "light")).strip(),
        "link_wait": float(deploy.get("link_wait", 0.0)),
        "ping_retries": int(deploy.get("ping_retries", 1)),
        "ping_count": int(deploy.get("ping_count", 3)),
        "ssh_connect_timeout": int(deploy.get("ssh_connect_timeout", 60)),
        "pull_timeout": float(deploy.get("pull_timeout", 600.0)),
        "staging_dir": resolve_staging_dir(
            str(deploy.get("staging_dir", "/home/light/ci_deploy")),
            arch,
            board,
        ),
        "zone1_work_dir": str(deploy.get("zone1_work_dir", "/root")).strip() or "/root",
        "zone1_dtb": str(deploy.get("zone1_dtb", "")).strip(),
        "scp_tmp_dir": scp_tmp_dir,
        "scp_tmp_file": f"{scp_tmp_dir}/f",
        "retry_zone0": 2 if boot_source == "tftp" else 0,
        "retry_network": 2,
        "retry_zone1": 1,
    }


def build_terminal(cfg: dict[str, Any], log_path: Path | None = None) -> Terminal:
    if cfg["mode"] == "qemu":
        return Terminal.from_qemu_socket(path=cfg["socket_path"], log_path=log_path)
    return Terminal.from_serial(
        port=cfg["serial_port"],
        baudrate=cfg["baudrate"],
        log_path=log_path,
    )


def run_cases(cfg: dict[str, Any]) -> int:
    for case_name in cfg["cases"]:
        case_fn = CASE_HANDLERS.get(case_name)
        if case_fn is None:
            available = ", ".join(sorted(CASE_HANDLERS.keys()))
            raise SystemExit(f"unknown case '{case_name}', available: {available}")

        if case_name == "zone0_start":
            try:
                rc = case_fn(cfg, None)
            except (TerminalTimeoutError, TerminalCommandError) as exc:
                print(f"[ci_runner] failed in case '{case_name}': {exc}", flush=True)
                return 1
            if rc != 0:
                return rc
            time.sleep(5.0)
            continue

        term = get_board_terminal(cfg) if cfg["mode"] == "board" else None
        if term is None and cfg["mode"] == "board":
            log_path = logs_dir(cfg) / "board_console.log"
            log_path.write_text("", encoding="utf-8")
            term = build_terminal(cfg, log_path)
            term.open()
            cfg["_board_term"] = term

        if cfg["mode"] == "qemu":
            with build_terminal(cfg) as qemu_term:
                try:
                    rc = case_fn(cfg, qemu_term)
                except (TerminalTimeoutError, TerminalCommandError) as exc:
                    print(
                        f"[ci_runner] failed in case '{case_name}': {exc}",
                        flush=True,
                    )
                    return 1
                if rc != 0:
                    return rc
        else:
            assert term is not None
            try:
                rc = case_fn(cfg, term)
            except (TerminalTimeoutError, TerminalCommandError) as exc:
                print(f"[ci_runner] failed in case '{case_name}': {exc}", flush=True)
                return 1
            if rc != 0:
                return rc
        time.sleep(5.0)
    return 0


def interrupt_board_run(signum: int, _frame: object) -> None:
    raise SystemExit(128 + signum)


def main() -> int:
    args = parse_args()
    cfg = load_runtime_config(args)
    board = cfg["mode"] == "board"
    if args.deploy_tftp and not board:
        raise SystemExit("--deploy-tftp requires board mode")
    if cfg["boot_source"] in ("local_fit", "tftp_fit"):
        if cfg["boot_source"] == "tftp_fit" and not args.deploy_tftp:
            raise SystemExit("TFTP FIT requires --deploy-tftp")
        if cfg["boot_source"] == "local_fit" and args.deploy_tftp:
            raise SystemExit("--deploy-tftp is incompatible with local FIT boot")
    if board:
        check_board_binding(cfg)
    if cfg["boot_source"] in ("local_fit", "tftp_fit"):
        console = Path(cfg["serial_port"])
        relay = Path(cfg["power_serial"])
        for device in (console, relay):
            if not device.is_char_device():
                raise SystemExit(f"board serial device unavailable: {device}")
        if console.resolve() == relay.resolve():
            raise SystemExit(
                "board console and relay must use different serial devices"
            )
    with ExitStack() as stack:
        if board:
            for sig in (signal.SIGTERM, signal.SIGINT):
                signal.signal(sig, interrupt_board_run)
            stack.enter_context(board_lease(cfg))
        if cfg["boot_source"] in ("local_fit", "tftp_fit"):
            # Interactive serial tools do not participate in board_lease.
            busy = subprocess.run(["fuser", "-s", cfg["serial_port"]], check=False)
            if busy.returncode == 0:
                raise SystemExit(f"board console is busy: {cfg['serial_port']}")
        if cfg["boot_source"] == "tftp_fit":
            stack.enter_context(publish_fit(cfg))
        elif args.deploy_tftp:
            deploy_board_boot_files(cfg)
        # Callbacks unwind before removing the published FIT and releasing the lease.
        stack.callback(release_logs_ownership, cfg)
        if board:
            stack.callback(board_power_off, cfg)
            stack.callback(close_board_terminal, cfg)
        else:
            stack.callback(terminate_managed_process, cfg)
        return run_cases(cfg)


if __name__ == "__main__":
    raise SystemExit(main())
