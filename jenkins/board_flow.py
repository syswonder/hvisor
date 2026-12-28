#!/usr/bin/env python3
"""Board CI flow helpers (zone0, login, network_and_trans, zone1)."""

from __future__ import annotations

import os
import re
import shlex
import shutil
import subprocess
import time
import uuid
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

from terminal import Terminal, TerminalCommandError, TerminalTimeoutError

ZONE0_READY_PATTERN = r"root@[^\r\n]*#\s?|(?:\r?\n)#\s*(?:\r?\n|$)"
GUNZIP_ARTIFACTS = {"hvisor.gz": "hvisor"}
SPLIT_PART_RE = re.compile(r"^(.+)\.part\.[a-z]{2}$")
BOARD_PUBKEY_LINE = re.compile(r"^ssh-(?:ed25519|rsa)\s+\S+")
BOARD_CMD_MARKER_RE = re.compile(r"__HV_M_(?P<run_id>[a-f0-9]{4}):(?P<rc>\d+)")
MAX_BOARD_CMD_LEN = 128
LOGIN_TOOLS_DEFAULT = [
    "ping",
    "ssh",
    "scp",
    "gzip",
    "gunzip",
    "cat",
    "ip",
    "test",
    "wc",
    "mkdir",
    "timeout",
    "stty",
]


def logs_dir(cfg: dict[str, Any]) -> Path:
    path = Path(cfg["workspace"]) / "logs"
    path.mkdir(parents=True, exist_ok=True)
    return path


def deploy_board_boot_files(cfg: dict[str, Any]) -> None:
    """Install the files U-Boot will request while the caller holds the board lease."""
    workspace = Path(cfg["workspace"])
    artifacts = {
        "hvisor.bin": workspace / ".tftp-staging/hvisor.bin",
        "Image": workspace / cfg["zone0_image"],
    }
    for dtb in cfg["zone0_dtbs"]:
        source = workspace / dtb
        artifacts[source.name] = source
    for source in artifacts.values():
        if not source.is_file() or source.stat().st_size == 0:
            raise FileNotFoundError(f"missing TFTP payload: {source}")

    destination = Path(cfg["tftp_dir"])
    print(f"[board] Deploy TFTP artifacts to {destination}", flush=True)
    destination.mkdir(parents=True, exist_ok=True)
    for entry in destination.iterdir():
        if entry.is_file() and not entry.is_symlink():
            entry.unlink()
    for name, source in artifacts.items():
        target = destination / name
        # Exclusive creation also prevents overwriting a preexisting symlink.
        with source.open("rb") as src, target.open("xb") as dst:
            shutil.copyfileobj(src, dst)
        target.chmod(0o644)


def release_logs_ownership(cfg: dict[str, Any]) -> None:
    """Return logs/ to the invoking user when ci_runner ran under sudo."""
    if os.geteuid() != 0:
        return
    sudo_uid = os.environ.get("SUDO_UID")
    sudo_gid = os.environ.get("SUDO_GID")
    if not sudo_uid or not sudo_gid:
        return
    uid, gid = int(sudo_uid), int(sudo_gid)
    path = Path(cfg["workspace"]) / "logs"
    if not path.is_dir():
        return
    for root, dirs, files in os.walk(path, topdown=False):
        for name in files:
            os.chown(os.path.join(root, name), uid, gid)
        for name in dirs:
            os.chown(os.path.join(root, name), uid, gid)
    os.chown(path, uid, gid)


def save_case_log(cfg: dict[str, Any], name: str, content: str) -> None:
    path = logs_dir(cfg) / name
    path.write_text(content, encoding="utf-8")
    print(f"[board_flow] saved {path}", flush=True)


def retry_step(
    name: str,
    fn: Callable[[], None],
    retries: int = 2,
    delay: float = 3.0,
    *,
    on_retry: Callable[[], None] | None = None,
) -> None:
    last_exc: Exception | None = None
    for attempt in range(retries + 1):
        if attempt > 0:
            print(f"[board_flow] retry {name} ({attempt}/{retries})", flush=True)
            if on_retry is not None:
                on_retry()
            time.sleep(delay)
        try:
            fn()
            return
        except (TerminalTimeoutError, TerminalCommandError) as exc:
            last_exc = exc
    assert last_exc is not None
    raise last_exc


def shell_pattern(cfg: dict[str, Any]) -> str:
    custom = str(cfg.get("zone0_ready_pattern", "")).strip()
    return custom or ZONE0_READY_PATTERN


def board_wait_shell(
    term: Terminal, cfg: dict[str, Any], timeout: float = 30.0
) -> None:
    # Send Enter so the shell prints a fresh prompt in new collector output.
    # wait_pattern only searches from the current offset onward.
    term.send("")
    if not term.wait_pattern(shell_pattern(cfg), timeout=timeout):
        raise TerminalTimeoutError("timed out waiting for shell prompt")


def board_run(
    term: Terminal,
    command: str,
    *,
    timeout: float = 30.0,
) -> tuple[int, str]:
    """Run a short shell command; completion is detected via wait_pattern on a marker."""
    if len(command) > MAX_BOARD_CMD_LEN:
        raise ValueError(
            f"board command too long ({len(command)} > {MAX_BOARD_CMD_LEN}): {command!r}"
        )
    run_id = uuid.uuid4().hex[:4]
    # A damaged echo can leave "__HV_M_<id>:0: not found" in a shell error.
    marker_needle = rf"__HV_M_{run_id}:(\d+)\r*\n"
    offset = term.offset()
    term.send(f"{command}; echo __HV_M_{run_id}:$?")

    if term.wait_pattern(marker_needle, timeout=timeout, from_offset=offset):
        chunk = term.tail_since(offset)
        if match := re.search(marker_needle, chunk):
            return int(match.group(1)), chunk[: match.start()]

    raise TerminalTimeoutError(
        f"timed out waiting for board command marker __HV_M_{run_id}",
        partial_output=term.tail_since(offset),
    )


def board_run_check(
    term: Terminal,
    command: str,
    *,
    timeout: float = 30.0,
) -> str:
    rc, output = board_run(term, command, timeout=timeout)
    if rc != 0:
        raise TerminalCommandError(
            f"command failed with rc={rc}: {command}\n{output.strip()}"
        )
    return output


def board_run_retry(
    term: Terminal,
    command: str,
    timeout: float,
    *,
    retries: int = 1,
    check_exit: bool = False,
) -> tuple[int, str]:
    last_exc: TerminalTimeoutError | None = None
    for attempt in range(retries + 1):
        if attempt > 0:
            print(f"[board] {last_exc}, retry {attempt}/{retries}", flush=True)
            time.sleep(3.0)
        try:
            rc, output = board_run(term, command, timeout=timeout)
            if check_exit and rc != 0:
                raise TerminalCommandError(
                    f"command failed with rc={rc}: {command}\n{output.strip()}"
                )
            return rc, output
        except TerminalTimeoutError as exc:
            last_exc = exc
    assert last_exc is not None
    raise last_exc


def board_power(cfg: dict[str, Any], action: str) -> None:
    power_port = str(cfg.get("power_serial", "")).strip()
    if not power_port:
        print(f"[power] skip {action}: power_serial is empty", flush=True)
        return
    script = cfg["workspace"] / "jenkins" / "board_power.sh"
    if not script.is_file():
        raise SystemExit(f"board power script not found: {script}")
    channel = str(cfg.get("power_channel", 4))
    print(f"[power] {action} port={power_port} channel={channel}", flush=True)
    subprocess.run(
        ["bash", str(script), action, power_port, channel],
        check=True,
        cwd=cfg["workspace"],
    )


def board_power_cycle(cfg: dict[str, Any]) -> None:
    board_power(cfg, "cycle")


def board_power_off(cfg: dict[str, Any]) -> None:
    board_power(cfg, "off")


def close_board_terminal(cfg: dict[str, Any]) -> None:
    term = cfg.get("_board_term")
    if term is not None:
        term.close()
        cfg["_board_term"] = None


def get_board_terminal(cfg: dict[str, Any]) -> Terminal | None:
    return cfg.get("_board_term")


def zone0_ready_pattern(cfg: dict[str, Any]) -> str:
    return shell_pattern(cfg)


def uboot_commands(cfg: dict[str, Any]) -> list[str]:
    raw = cfg.get("uboot_cmds")
    if isinstance(raw, list):
        cmds = [str(item).strip() for item in raw if str(item).strip()]
        if cmds:
            return cmds
    cmd = str(cfg.get("uboot_cmd", "")).strip()
    return [cmd] if cmd else []


def board_wait_uboot_prompt(
    term: Terminal,
    pattern: str,
    timeout: float,
    *,
    autoboot_window: float = 0.0,
) -> None:
    if autoboot_window > 0:
        deadline = time.monotonic() + autoboot_window
        while time.monotonic() < deadline:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            if term.wait_pattern(pattern, timeout=min(0.2, remaining)):
                return
            term.send(" ")
    else:
        term.send("")
        term.send("")
    if not term.wait_pattern(pattern, timeout=timeout):
        raise TerminalTimeoutError(
            f"timed out waiting for U-Boot prompt (pattern={pattern!r})"
        )


def send_board_uboot_commands(cfg: dict[str, Any], term: Terminal) -> None:
    cmds = uboot_commands(cfg)
    if not cmds:
        return
    uboot_ready = str(cfg.get("uboot_ready_pattern", "")).strip() or r"=>"
    initial_timeout = float(cfg.get("uboot_prompt_timeout", 60.0))
    step_timeout = float(cfg.get("uboot_step_timeout", 0.0))
    if step_timeout <= 0:
        step_timeout = max(initial_timeout, 60.0)
    autoboot_window = float(cfg.get("uboot_autoboot_window", 0.0))
    board_wait_uboot_prompt(
        term,
        uboot_ready,
        timeout=initial_timeout,
        autoboot_window=autoboot_window,
    )
    for index, cmd in enumerate(cmds):
        term.send(cmd)
        if index < len(cmds) - 1:
            board_wait_uboot_prompt(term, uboot_ready, timeout=step_timeout)


def boot_local_fit(cfg: dict[str, Any], term: Terminal, power_offset: int) -> None:
    shell = zone0_ready_pattern(cfg)
    timeout = cfg["zone0_shell_timeout"]
    firmware = cfg["uboot_interrupt_pattern"]
    prompt_timeout = cfg["uboot_prompt_timeout"]
    print("[board] waiting for the default eMMC boot", flush=True)
    if not term.wait_pattern(
        firmware, timeout=prompt_timeout, from_offset=power_offset
    ):
        raise TerminalTimeoutError("no boot firmware output after relay power cycle")
    boot_start = re.search(firmware, term.tail_since(power_offset))
    assert boot_start is not None
    if not term.wait_pattern(
        shell, timeout=timeout, from_offset=power_offset + boot_start.end()
    ):
        raise TerminalTimeoutError("timed out waiting for the default eMMC boot")

    fit = cfg["local_fit"]
    checksum_line = shlex.quote(f"{fit['sha256']}  {fit['path']}")
    board_run_check(term, f"echo {checksum_line} | sha256sum -c -")
    print(f"[board] verified SHA-256 of {fit['path']}", flush=True)
    board_run_check(term, "sync")

    reboot_offset = term.offset()
    term.send("systemctl reboot")
    interrupt_fit_boot(cfg, term, reboot_offset)
    commands = cfg["uboot_cmds"]
    for command in commands[:-1]:
        run_uboot_checked(cfg, term, command)

    offset = term.offset()
    term.send(commands[-1])
    if not term.wait_pattern(shell, timeout=timeout, from_offset=offset):
        raise TerminalTimeoutError("timed out waiting for Zone 0 after local FIT boot")
    print("[board] Zone 0 reached from the preinstalled FIT", flush=True)


def interrupt_fit_boot(cfg: dict[str, Any], term: Terminal, start: int) -> None:
    if not term.wait_pattern(
        cfg["uboot_interrupt_pattern"],
        timeout=cfg["uboot_prompt_timeout"],
        from_offset=start,
    ):
        raise TerminalTimeoutError("timed out waiting for FIT boot firmware")

    prompt = cfg["uboot_ready_pattern"]
    deadline = time.monotonic() + cfg["uboot_autoboot_window"]
    # Start during early firmware output, before the zero-second countdown.
    while time.monotonic() < deadline:
        term.send("\x03", end="")
        if term.wait_pattern(prompt, timeout=0.05, from_offset=start):
            break
    else:
        raise TerminalTimeoutError("timed out interrupting autoboot with Ctrl+C")

    if re.search(r"(?m)^boot mode: recovery\b", term.tail_since(start)):
        raise TerminalCommandError("U-Boot entered recovery mode")


def run_uboot_checked(cfg: dict[str, Any], term: Terminal, command: str) -> str:
    marker = f"__CI_UBOOT_{uuid.uuid4().hex[:6]}"
    result = rf"(?m)^{marker}:([01])\r*$"
    offset = term.offset()
    # Some network errors leave the cursor in the middle of the line.
    term.send(f"if {command}; then echo {marker}:0; else echo; echo {marker}:1; fi")
    timeout = cfg["uboot_step_timeout"]
    if not term.wait_pattern(result, timeout=timeout, from_offset=offset):
        raise TerminalTimeoutError(f"timed out checking U-Boot command: {command}")
    output = term.tail_since(offset)
    match = re.search(result, output)
    if not match or match[1] != "0":
        raise TerminalCommandError(f"U-Boot command failed: {command}\n{output[-300:]}")
    if not term.wait_pattern(
        cfg["uboot_ready_pattern"], timeout=timeout, from_offset=offset + match.end()
    ):
        raise TerminalTimeoutError(f"no U-Boot prompt after: {command}")
    return output[: match.start()]


def release_seaway_phy(cfg: dict[str, Any], term: Terminal) -> None:
    """Deassert NJ V10 GMAC0 reset. Stock U-Boot toggles GPIO4_B3 instead."""

    def read_register(addr: str) -> int:
        reply = run_uboot_checked(cfg, term, f"md.l {addr} 1")
        value = re.search(rf"(?m)^{addr}: ([0-9a-f]{{8}})\b", reply)
        if not value:
            raise TerminalCommandError(f"could not read PHY GPIO register {addr}")
        return int(value[1], 16)

    if (
        "rockchip,rk3588" not in run_uboot_checked(cfg, term, "fdt print / compatible")
        or "0xfec20000" not in run_uboot_checked(cfg, term, "fdt print gpio1 reg")
        or read_register("fec20078") != 0x0101157C
        or read_register("fd5f8024") & 0xF00
    ):
        raise TerminalCommandError("unexpected RK3588 GPIO1_A6 configuration")
    # GPIO v2 high halfword is a write mask. Set only A6, data before direction.
    run_uboot_checked(cfg, term, "mw.l fec20000 00400040 1")
    run_uboot_checked(cfg, term, "mw.l fec20008 00400040 1")
    time.sleep(0.1)
    if not read_register("fec20070") & 0x40:
        raise TerminalCommandError("GPIO1_A6 still holds the PHY in reset")


def boot_tftp_fit(cfg: dict[str, Any], term: Terminal, power_offset: int) -> None:
    interrupt_fit_boot(cfg, term, power_offset)
    boot_log = term.tail_since(power_offset)
    if re.search(r"(?mi)^Net:[ \t]+No ethernet found\.\s*$", boot_log):
        raise TerminalCommandError(
            "U-Boot found no Ethernet device for TFTP. Check the boot device tree."
        )
    fit = cfg["tftp_fit"]
    if fit.get("release_phy_reset"):
        release_seaway_phy(cfg, term)
    for name, value in (
        ("ethrotate", "no"),
        ("netretry", "no"),
        ("ethact", fit["ethact"]),
        ("ipaddr", cfg["board_ip"]),
        ("netmask", cfg["board_netmask"]),
        ("serverip", cfg["host_ip"]),
    ):
        run_uboot_checked(cfg, term, f"setenv {name} {value}")

    download, checksum, extract, boot = cfg["uboot_cmds"]
    download = download.replace("{host_ip}", cfg["host_ip"]).replace(
        "{fit_path}", cfg["fit_path"]
    )
    output = run_uboot_checked(cfg, term, download)
    meta = cfg["fit_meta"]
    size = meta["size"]
    if not re.search(rf"(?m)^Bytes transferred = {size} \({size:x} hex\)\r*$", output):
        raise TerminalCommandError("TFTP FIT length mismatch")
    output = run_uboot_checked(cfg, term, checksum)
    crc = re.search(r"(?m)^CRC32 for .* ==> ([0-9a-f]{8})\r*$", output)
    if not crc or crc[1] != meta["crc32"]:
        raise TerminalCommandError("TFTP FIT CRC32 mismatch")
    run_uboot_checked(cfg, term, extract)
    offset = term.offset()
    term.send(boot)
    firmware = cfg["uboot_interrupt_pattern"]
    failure = r"panic occurred|Kernel panic|unhandled mmio fault|Synchronous Abort"
    shell = zone0_ready_pattern(cfg)
    if not term.wait_pattern(
        rf"{firmware}|{failure}|^=>[ \t]*\r*$|{shell}",
        timeout=cfg["zone0_shell_timeout"],
        from_offset=offset,
    ):
        raise TerminalTimeoutError("timed out waiting for Zone 0 after TFTP FIT boot")
    log = term.tail_since(offset)
    if error := re.search(failure, log):
        raise TerminalCommandError(f"Zone 0 boot failed: {error[0]}")
    if re.search(firmware, log) or re.search(cfg["uboot_ready_pattern"], log):
        raise TerminalCommandError("unexpected reset or U-Boot prompt after bootm")

    marker = meta["marker"]
    if (
        not re.search(rf"(?m)^\s*Description:\s+{re.escape(marker)}\r*$", log)
        or not re.search(rf"(?m)^\s*Hash value:\s+{meta['hvisor_sha256']}\r*$", log)
        or "Hello, start HVISOR at 0x500000!" not in log
        or not re.search(shell, log)
    ):
        raise TerminalCommandError("missing current hvisor FIT marker, hash or startup")
    stamp = board_run_check(
        term, r"tr '\000' '\n' < /proc/device-tree/chosen/hvisor,ci-build"
    )
    if marker not in stamp.splitlines():
        raise TerminalCommandError("wrong Zone 0 build marker")
    print(f"[board] verified TFTP FIT in Zone 0: {marker}", flush=True)


def boot_board_zone0(cfg: dict[str, Any], term: Terminal) -> None:
    offset = term.offset()
    board_power_cycle(cfg)
    if cfg.get("boot_source") == "local_fit":
        boot_local_fit(cfg, term, offset)
        return
    if cfg.get("boot_source") == "tftp_fit":
        boot_tftp_fit(cfg, term, offset)
        return
    send_board_uboot_commands(cfg, term)
    timeout = float(cfg.get("zone0_shell_timeout", 180.0))
    if not term.wait_pattern(zone0_ready_pattern(cfg), timeout=timeout):
        raise TerminalTimeoutError("timed out waiting for zone0 shell prompt")


def board_login_user(term: Terminal, cfg: dict[str, Any]) -> str:
    _, out = board_run(term, "id -un", timeout=15.0)
    for line in out.splitlines():
        candidate = line.strip()
        if candidate and re.fullmatch(r"[\w.-]+", candidate):
            return candidate
    raise TerminalCommandError(f"failed to detect board login user: {out.strip()!r}")


def prepare_board_shell(cfg: dict[str, Any], term: Terminal) -> None:
    if cfg.get("_board_shell_ready"):
        return
    user = board_login_user(term, cfg)
    cfg["board_is_root"] = user == "root"
    board_run(term, "export HOME=$(cd ~ && pwd)", timeout=15.0)
    cfg["_board_shell_ready"] = True
    print(f"[board] shell ready: user={user}", flush=True)


def check_login_tools(cfg: dict[str, Any], term: Terminal) -> None:
    tools = cfg.get("login_tools") or LOGIN_TOOLS_DEFAULT
    missing: list[str] = []
    for tool in tools:
        name = str(tool)
        # A UART overrun can drop the reply marker. Only repeat the read-only
        # probe on timeout. A nonzero exit status still means the tool is missing.
        rc, _ = board_run_retry(
            term,
            f"command -v {shlex.quote(name)} >/dev/null",
            timeout=15.0,
        )
        if rc != 0:
            missing.append(name)
    if missing:
        print(f"[login] WARNING: missing required tools: {missing}", flush=True)
        raise SystemExit(1)
    print(f"[login] all required tools available ({len(tools)})", flush=True)


def netmask_prefix(netmask: str) -> int:
    try:
        return sum(bin(int(part)).count("1") for part in netmask.split("."))
    except (ValueError, AttributeError):
        return 24


def board_ssh_host(cfg: dict[str, Any]) -> str:
    return f"{cfg['host_user']}@{cfg['host_ip']}"


def board_path(work_dir: str, *parts: str) -> str:
    rel = "/".join(parts)
    if work_dir == "~":
        return f"~/{rel}" if rel else "~"
    return f"{work_dir}/{rel}" if rel else work_dir


def ping_success(output: str) -> bool:
    if re.search(r"0%\s*(?:packet\s*)?loss\b", output, re.I):
        return True
    if re.search(r"0%\s*包丢失", output):
        return True
    match = re.search(r"(\d+)\s*packets?\s*received", output, re.I)
    if match and int(match.group(1)) > 0:
        return True
    match = re.search(r"已接收\s*(\d+)\s*个包", output)
    return bool(match and int(match.group(1)) > 0)


def board_pubkey_from_output(output: str) -> str | None:
    for line in output.splitlines():
        candidate = line.strip()
        if BOARD_PUBKEY_LINE.match(candidate):
            return candidate
    return None


def export_board_ssh_env(cfg: dict[str, Any], term: Terminal) -> None:
    if cfg.get("_board_ssh_env"):
        return
    connect = int(cfg.get("ssh_connect_timeout", 60))
    board_run(
        term, f"export CI_SSH_HOST={shlex.quote(board_ssh_host(cfg))}", timeout=15.0
    )
    board_run(term, 'export CI_SSH_OPTS="-o BatchMode=yes"', timeout=15.0)
    board_run(
        term,
        f'export CI_SSH_OPTS="$CI_SSH_OPTS -o ConnectTimeout={connect}"',
        timeout=15.0,
    )
    board_run(
        term,
        'export CI_SSH_OPTS="$CI_SSH_OPTS -o StrictHostKeyChecking=no"',
        timeout=15.0,
    )
    cfg["_board_ssh_env"] = True


def setup_board_interface(cfg: dict[str, Any], term: Terminal) -> None:
    board_ip = str(cfg.get("board_ip", "")).strip()
    board_iface = str(cfg.get("board_iface", "")).strip()
    if not board_ip or not board_iface:
        return
    netmask = str(cfg.get("board_netmask", "255.255.255.0")).strip() or "255.255.255.0"
    prefix = netmask_prefix(netmask)
    board_run(
        term, f"ip addr flush dev {board_iface} 2>/dev/null || true", timeout=15.0
    )
    board_run(term, f"ip addr add {board_ip}/{prefix} dev {board_iface}", timeout=30.0)
    board_run(term, f"ip link set {board_iface} down", timeout=15.0)
    board_run(term, f"ip link set {board_iface} up", timeout=15.0)
    link_wait = float(cfg.get("link_wait", 0.0))
    if link_wait > 0:
        print(f"[network] waiting {link_wait}s for link", flush=True)
        time.sleep(link_wait)
    board_wait_shell(term, cfg, timeout=10.0)


def ping_host(cfg: dict[str, Any], term: Terminal) -> None:
    host_ip = cfg["host_ip"]
    ping_count = int(cfg.get("ping_count", 3))
    ping_retries = int(cfg.get("ping_retries", 1))
    ping_output = ""
    for attempt in range(ping_retries):
        if attempt > 0:
            retry_wait = float(cfg.get("link_wait", 5.0)) or 5.0
            print(f"[network] ping retry {attempt + 1}/{ping_retries}", flush=True)
            time.sleep(retry_wait)
        board_run(
            term,
            f"ping -c {ping_count} -W 5 {host_ip} >/tmp/ci_ping.log 2>&1",
            timeout=30.0 + ping_count * 5.0,
        )
        _, ping_output = board_run(term, "cat /tmp/ci_ping.log", timeout=15.0)
        if ping_success(ping_output):
            break
    save_case_log(cfg, "deploy_ping.log", f"=== ping {host_ip} ===\n{ping_output}\n")
    if not ping_success(ping_output):
        raise TerminalCommandError(f"ping {host_ip} failed")
    print(f"[network] ping {host_ip} ok", flush=True)


def probe_board_ssh(cfg: dict[str, Any], term: Terminal) -> None:
    export_board_ssh_env(cfg, term)
    host_user = cfg["host_user"]
    host_ip = cfg["host_ip"]
    connect_timeout = int(cfg.get("ssh_connect_timeout", 60))
    board_limit = connect_timeout + 15
    probe_rc, probe_out = board_run(
        term,
        f"timeout {board_limit} ssh $CI_SSH_OPTS $CI_SSH_HOST true </dev/null",
        timeout=float(board_limit + 30),
    )
    if probe_rc == 0:
        print("[network] ssh to CI host ok", flush=True)
        return
    _, pub_out = board_run(
        term,
        "cat ~/.ssh/id_ed25519.pub 2>/dev/null || true",
        timeout=15.0,
    )
    if not board_pubkey_from_output(pub_out):
        _, pub_out2 = board_run(
            term, "cat ~/.ssh/id_rsa.pub 2>/dev/null || true", timeout=15.0
        )
        pub_out = pub_out + pub_out2
    pubkey = board_pubkey_from_output(pub_out)
    if not pubkey:
        raise TerminalCommandError(
            f"ssh probe to {host_user}@{host_ip} failed and board public key not found\n"
            f"{probe_out.strip()}"
        )
    auth_keys = f"/home/{host_user}/.ssh/authorized_keys"
    raise TerminalCommandError(
        f"ssh probe to {host_user}@{host_ip} failed; add board public key to "
        f"{auth_keys} on the CI host:\n{pubkey}"
    )


def setup_board_network(cfg: dict[str, Any], term: Terminal) -> None:
    setup_board_interface(cfg, term)
    ping_host(cfg, term)
    probe_board_ssh(cfg, term)


def resolve_staging_dir(raw: str, arch: str, board: str) -> str:
    base = (raw or "/home/light/ci_deploy").rstrip("/")
    suffix = f"{arch}__{board.replace('/', '__')}"
    if base.endswith(suffix):
        return base
    return f"{base}/{suffix}"


def stage_board_files(cfg: dict[str, Any]) -> None:
    script = cfg["workspace"] / "jenkins" / "board_stage.sh"
    if not script.is_file():
        raise SystemExit(f"board stage script not found: {script}")
    env = os.environ.copy()
    env["ARCH"] = cfg["arch"]
    env["BOARD"] = cfg["board"]
    env["WORKSPACE_ROOT"] = str(cfg["workspace"])
    env["HVISOR_TOOL_PATH"] = cfg["hvisor_tool_path"]
    env["STAGING_DIR"] = cfg["staging_dir"]
    if cfg.get("zone1_dtb"):
        zone1_dtb = Path(cfg["zone1_dtb"])
        if not zone1_dtb.is_absolute():
            zone1_dtb = cfg["workspace"] / zone1_dtb
        env["ZONE1_DTB"] = str(zone1_dtb.resolve())
    subprocess.run(["bash", str(script)], check=True, cwd=cfg["workspace"], env=env)


def staging_alias(cfg: dict[str, Any]) -> str:
    alias = Path("/tmp/s") / cfg["board"].replace("/", "_")
    target = Path(cfg["staging_dir"])
    alias.parent.mkdir(parents=True, exist_ok=True)
    if alias.is_symlink() or alias.exists():
        alias.unlink()
    alias.symlink_to(target, target_is_directory=True)
    return str(alias)


def parse_staging(
    staging_path: Path,
) -> tuple[list[str], dict[str, list[str]], list[str]]:
    regular: list[str] = []
    split_groups: dict[str, list[str]] = {}
    for entry in staging_path.iterdir():
        if not entry.is_file():
            continue
        name = entry.name
        match = SPLIT_PART_RE.match(name)
        if match:
            split_groups.setdefault(match.group(1), []).append(name)
            continue
        regular.append(name)
    for base in split_groups:
        split_groups[base] = sorted(split_groups[base])
    parts = [part for names in split_groups.values() for part in names]
    pull_files = sorted(
        regular + parts, key=lambda n: staging_path.joinpath(n).stat().st_size
    )
    return regular, split_groups, pull_files


def file_pull_timeout(file_size: int, remaining: float) -> float:
    needed = max(90.0, file_size / 8192.0 + 45.0)
    return min(remaining, needed)


def ensure_scp_tmp(cfg: dict[str, Any], term: Terminal) -> None:
    board_run(term, f"mkdir -p {cfg['scp_tmp_dir']}", timeout=15.0)


def scp_one_to_tmp(
    cfg: dict[str, Any],
    term: Terminal,
    name: str,
    file_size: int,
    file_timeout: float,
    all_logs: list[str],
) -> None:
    tmp = cfg["scp_tmp_dir"]
    tmp_file = cfg["scp_tmp_file"]
    scp_limit = max(60, int(file_timeout) - 5)
    scp_cmd = (
        f"timeout {scp_limit} scp -q $CI_SSH_OPTS $CI_SSH_HOST:$CI_D/{name} "
        f"$CI_F </dev/null 2>/dev/null"
    )
    dest_in_tmp = f"{tmp}/{name}"
    try:
        rc, out = board_run_retry(term, scp_cmd, file_timeout, retries=0)
        if rc != 0:
            raise TerminalCommandError(f"board scp failed for {name!r}: {out.strip()}")
        rc, out = board_run_retry(term, f"cp {tmp_file} {dest_in_tmp}", 30.0, retries=0)
        if rc != 0:
            raise TerminalCommandError(
                f"board tmp install failed for {name!r}: {out.strip()}"
            )
    except TerminalTimeoutError:
        check_tmp = f"test $(wc -c < {tmp_file}) -eq {file_size}"
        rc, out = board_run_retry(term, check_tmp, 30.0, retries=0)
        if rc != 0:
            all_logs.append(f"=== scp_{name} timeout ===\n{out}\n")
            raise
        rc, out = board_run_retry(term, f"cp {tmp_file} {dest_in_tmp}", 30.0, retries=0)
        if rc != 0:
            raise TerminalCommandError(
                f"board tmp install failed for {name!r}: {out.strip()}"
            )
        print(f"[trans] scp recovered after timeout: {name}", flush=True)
    all_logs.append(f"=== scp_{name} ok ===\n")


def assemble_split_in_tmp(
    cfg: dict[str, Any],
    term: Terminal,
    staging_path: Path,
    base: str,
    parts: list[str],
    all_logs: list[str],
) -> None:
    tmp = cfg["scp_tmp_dir"]
    expected_size = sum(staging_path.joinpath(part).stat().st_size for part in parts)
    out_path = f"{tmp}/{base}"
    print(f"[trans] assemble {base} from {len(parts)} part(s) in tmp", flush=True)
    board_run_check(term, f"cp {tmp}/{parts[0]} {out_path}", timeout=60.0)
    for part in parts[1:]:
        board_run_check(term, f"cat {tmp}/{part} >> {out_path}", timeout=60.0)
    board_run_check(
        term, f"test $(wc -c < {out_path}) -eq {expected_size}", timeout=30.0
    )
    for part in parts:
        board_run(term, f"rm -f {tmp}/{part}", timeout=15.0)
    all_logs.append(f"=== assemble {base} ===\n")


def gunzip_in_tmp(
    cfg: dict[str, Any], term: Terminal, gz_name: str, all_logs: list[str]
) -> None:
    raw_name = GUNZIP_ARTIFACTS[gz_name]
    raw_path = Path(cfg["hvisor_tool_path"]) / "output" / raw_name
    raw_size = raw_path.stat().st_size
    tmp = cfg["scp_tmp_dir"]
    print(f"[trans] gunzip in tmp: {gz_name} -> {raw_name}", flush=True)
    board_run_check(term, f"gunzip -f {tmp}/{gz_name}", timeout=120.0)
    board_run_check(
        term, f"test $(wc -c < {tmp}/{raw_name}) -eq {raw_size}", timeout=30.0
    )
    all_logs.append(f"=== gunzip {raw_name} ===\n")


def install_tmp_to_workdir(
    cfg: dict[str, Any], term: Terminal, names: list[str]
) -> None:
    work_dir = cfg["zone1_work_dir"]
    tmp = cfg["scp_tmp_dir"]
    board_run(term, f"mkdir -p {work_dir}", timeout=15.0)
    for name in names:
        board_run_check(
            term, f"cp {tmp}/{name} {board_path(work_dir, name)}", timeout=60.0
        )
    for script in ("boot_zone1.sh", "hvisor", "check_serial.sh"):
        board_run(
            term,
            f"chmod +x {board_path(work_dir, script)} 2>/dev/null || true",
            timeout=15.0,
        )
    print(f"[trans] installed {len(names)} file(s) to {work_dir}", flush=True)


def pull_to_tmp_and_install(cfg: dict[str, Any], term: Terminal) -> None:
    stage_board_files(cfg)
    staging_path = Path(cfg["staging_dir"])
    if not staging_path.is_dir():
        raise TerminalCommandError(f"staging dir not found: {staging_path}")
    staging_dir = staging_alias(cfg)
    ensure_scp_tmp(cfg, term)
    export_board_ssh_env(cfg, term)
    board_run(term, f"export CI_D={shlex.quote(staging_dir)}", timeout=15.0)
    board_run(term, f"export CI_T={shlex.quote(cfg['scp_tmp_dir'])}", timeout=15.0)
    board_run(term, f"export CI_F={shlex.quote(cfg['scp_tmp_file'])}", timeout=15.0)
    regular_files, split_groups, pull_files = parse_staging(staging_path)
    if not pull_files:
        raise TerminalCommandError(f"no staged files in {staging_path}")
    pull_timeout = float(cfg.get("pull_timeout", 600.0))
    deadline = time.monotonic() + pull_timeout
    all_logs: list[str] = []
    tmp = cfg["scp_tmp_dir"]
    stale = sorted(set(pull_files) | set(split_groups) | set(GUNZIP_ARTIFACTS.values()))
    for name in stale:
        board_run(term, f"rm -f {tmp}/{name}", timeout=15.0)
    print(f"[trans] pulling {len(pull_files)} file(s) to {tmp}", flush=True)
    for index, name in enumerate(pull_files, start=1):
        if index > 1:
            time.sleep(3.0)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TerminalTimeoutError("pull timed out before completing scp")
        file_size = staging_path.joinpath(name).stat().st_size
        file_timeout = file_pull_timeout(file_size, remaining)
        print(f"[trans] scp ({index}/{len(pull_files)}): {name}", flush=True)
        scp_one_to_tmp(cfg, term, name, file_size, file_timeout, all_logs)
    for base, parts in sorted(split_groups.items()):
        assemble_split_in_tmp(cfg, term, staging_path, base, parts, all_logs)
    for gz_name in GUNZIP_ARTIFACTS:
        if gz_name in regular_files or gz_name in split_groups:
            gunzip_in_tmp(cfg, term, gz_name, all_logs)
    install_names = sorted(set(regular_files) | set(split_groups))
    for gz, raw in GUNZIP_ARTIFACTS.items():
        if gz in install_names:
            install_names.remove(gz)
            install_names.append(raw)
    install_tmp_to_workdir(cfg, term, install_names)
    save_case_log(cfg, "deploy_scp.log", "".join(all_logs))


def strip_board_markers(text: str) -> str:
    return BOARD_CMD_MARKER_RE.sub("", text)


def parse_boot_script_lines(content: str) -> list[str]:
    content = strip_board_markers(content)
    lines: list[str] = []
    for raw in content.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("#!/"):
            continue
        if "__HV_M_" in line or "; echo " in line:
            continue
        lines.append(line)
    return lines


def zone_list_shows_running(output: str, zone_name: str = "linux2") -> None:
    """hvisor-tool zone list returns zone count as exit code; validate output instead."""
    for line in output.splitlines():
        columns = [column.strip() for column in line.strip().strip("|").split("|")]
        if len(columns) == 4 and columns[2] == zone_name and columns[3] == "running":
            return
    raise TerminalCommandError(
        f"zone list missing running {zone_name!r}:\n{output.strip()}"
    )


def board_zone_list_shows_running(
    term: Terminal,
    zone_name: str = "linux2",
) -> None:
    # hvisor-tool returns zone count (non-zero) from zone list; validate output instead.
    _, out = board_run(term, "./hvisor zone list", timeout=15.0)
    zone_list_shows_running(out, zone_name)


def boot_line_command(work_dir: str, line: str) -> str:
    stripped = line.rstrip()
    if stripped.startswith("cd "):
        inner = stripped
    else:
        inner = f"cd {work_dir} && {stripped}"
    if stripped.endswith("&"):
        return f"( {inner} )"
    return inner


def line_timeout(line: str) -> float:
    if "&" in line or "nohup" in line:
        return 30.0
    return 120.0


@contextmanager
def zone1_session(cfg: dict[str, Any], term: Terminal, pts: str) -> Iterator[None]:
    """Run Zone 1 commands through its PTY over the existing Zone 0 terminal."""
    timeout = cfg["zone1_boot_timeout"]
    with term.zone1_console(pts):
        # A command receipt proves the inner shell is ready, including on
        # images whose prompts differ or are obscured by ANSI control codes.
        deadline = time.monotonic() + timeout
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                rc, _ = term.run("zone1-shell", ":", timeout=min(5, remaining))
            except TerminalTimeoutError:
                continue
            if rc == 0:
                break
        else:
            raise TerminalTimeoutError("Zone 1 did not respond to a shell command")

        if cfg.get("boot_source") == "tftp_fit":
            rc, stamp = term.run(
                "zone1-marker",
                r"tr '\000' '\n' < /proc/device-tree/chosen/hvisor,ci-guest",
                timeout=timeout,
            )
            if rc or cfg["fit_meta"]["marker"] not in stamp.splitlines():
                raise TerminalCommandError("wrong Zone 1 build marker")
            print(f"[board] verified Zone 1: {cfg['fit_meta']['marker']}", flush=True)
        for command in cfg["zone1_commands"]:
            rc, _ = term.run("zone1-command", command, timeout=timeout)
            if rc != 0:
                raise TerminalCommandError(
                    f"Zone 1 command exited with {rc}: {command}"
                )
        yield


def run_boot_script_lines(cfg: dict[str, Any], term: Terminal) -> None:
    work_dir = cfg["zone1_work_dir"]
    boot_script = "boot_zone1.sh"
    _, content = board_run(
        term, f"cat {board_path(work_dir, boot_script)}", timeout=30.0
    )
    lines = parse_boot_script_lines(content)
    if not lines:
        raise TerminalCommandError(f"no executable lines in {boot_script}")
    print(f"[zone1] running {len(lines)} line(s) from {boot_script}", flush=True)
    for index, line in enumerate(lines, start=1):
        cmd = boot_line_command(work_dir, line)
        if len(cmd) > MAX_BOARD_CMD_LEN:
            raise TerminalCommandError(
                f"boot line {index} too long ({len(cmd)} > {MAX_BOARD_CMD_LEN}): {line!r}"
            )
        try:
            board_run_check(term, cmd, timeout=line_timeout(line))
        except TerminalCommandError as exc:
            raise TerminalCommandError(
                f"boot line {index} failed: {line}\n{exc}"
            ) from exc


def boot_board_zone0_with_retry(cfg: dict[str, Any], term: Terminal) -> None:
    retry_step(
        "zone0_boot",
        lambda: boot_board_zone0(cfg, term),
        retries=int(cfg.get("retry_zone0", 2)),
    )


def board_login(cfg: dict[str, Any], term: Terminal) -> int:
    prepare_board_shell(cfg, term)
    check_login_tools(cfg, term)
    if cfg.get("boot_source") in ("local_fit", "tftp_fit"):
        board_run_check(term, "sync")
    return 0


def pull_zone1_tftp(cfg: dict[str, Any], term: Terminal) -> None:
    """Fetch the current cell's guest over the Linux interface, without SSH keys."""
    iface = shlex.quote(cfg["board_iface"])
    host = cfg["host_ip"]
    addr = cfg["board_ip"]
    prefix = netmask_prefix(cfg["board_netmask"])
    board_run_check(term, f"ip link set {iface} up")
    board_run_check(term, f"ip addr replace {addr}/{prefix} dev {iface}")
    # A second, disconnected NIC can retain the same subnet from the stock OS.
    board_run_check(term, f"ip route replace {host}/32 dev {iface} src {addr}")
    board_run_check(term, f"ip route get {host} | grep -F 'dev {iface} '")
    rc, output = board_run(term, f"ping -I {iface} -c 3 -W 3 {host}")
    save_case_log(cfg, "deploy_ping.log", output)
    if rc:
        board_run(term, f"ip -s link show {iface}; ip neigh show {host}")
        board_run(term, "grep -E 'eth[01]|fe1b0000|fe1c0000' /proc/interrupts")
        raise TerminalCommandError(f"Linux ping to {host} via {iface} failed")
    directory = "/run/hv-" + uuid.uuid4().hex[:8]
    board_run_check(term, f"mkdir -m 700 {directory} && cd {directory}")
    remote = shlex.quote(cfg["zone1_path"])
    board_run_check(
        term, f"timeout 90 busybox tftp -g -r {remote} -l z.tgz {host}", timeout=100
    )
    digest = cfg["fit_meta"]["zone1_bundle_sha256"]
    board_run_check(term, f"echo '{digest}  z.tgz' | sha256sum -c -")
    # Zone 0's RTC can lag the build host. Use the extraction time on tmpfs.
    board_run_check(term, "tar xzmf z.tgz && test -x ./hvisor")
    cfg["zone1_work_dir"] = directory
    print(f"[network] verified Zone 1 archive on {iface}: {digest}", flush=True)


def board_network_and_trans(cfg: dict[str, Any], term: Terminal) -> int:
    def run_trans() -> None:
        if cfg.get("boot_source") == "tftp_fit":
            pull_zone1_tftp(cfg, term)
            return
        setup_board_network(cfg, term)
        pull_to_tmp_and_install(cfg, term)

    def on_network_retry() -> None:
        term.send("\x03")
        time.sleep(1.0)
        board_wait_shell(term, cfg, timeout=30.0)

    retry_step(
        "network_and_trans",
        run_trans,
        retries=int(cfg.get("retry_network", 2)),
        on_retry=on_network_retry,
    )
    return 0


def board_zone1_stop(cfg: dict[str, Any], term: Terminal) -> None:
    """Stop zone1 before a retry (hvisor-tool: zone shutdown -id <id>)."""
    work_dir = cfg["zone1_work_dir"]
    zone_id = int(cfg.get("zone1_id", 1))
    board_run(term, f"cd {work_dir}", timeout=15.0)
    rc, out = board_run(term, f"./hvisor zone shutdown -id {zone_id}", timeout=60.0)
    if rc != 0:
        print(
            f"[zone1] shutdown rc={rc} (zone may not be running): {out.strip()}",
            flush=True,
        )
    board_wait_shell(term, cfg, timeout=30.0)


def board_zone1_start(cfg: dict[str, Any], term: Terminal) -> int:
    work_dir = cfg["zone1_work_dir"]

    def run_zone1() -> None:
        board_run_check(term, f"cd {shlex.quote(work_dir)}", timeout=15.0)
        previous = term.pts_paths()
        if cfg.get("boot_source") == "tftp_fit":
            # The checked archive contains a self-contained script. Serial output
            # can include bracketed-paste escapes and asynchronous kernel logs.
            board_run_check(term, "sh -e ./boot_zone1.sh", timeout=120)
        else:
            run_boot_script_lines(cfg, term)
        board_zone_list_shows_running(term, str(cfg.get("zone1_name", "linux2")))
        pts = term.wait_for_new_pty(previous, timeout=cfg["zone1_boot_timeout"])
        offset = term.offset()
        try:
            with zone1_session(cfg, term, pts):
                pass
        finally:
            path = logs_dir(cfg) / "zone1_inner_serial.log"
            with path.open("a", encoding="utf-8") as log:
                log.write(term.tail_since(offset))

    retry_step(
        "zone1_start",
        run_zone1,
        retries=int(cfg.get("retry_zone1", 1)),
        on_retry=lambda: board_zone1_stop(cfg, term),
    )
    print("zone1_started successfully", flush=True)
    return 0
