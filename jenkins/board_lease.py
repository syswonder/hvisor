"""Host-wide leases for hardware used by the Jenkins board runner."""

from __future__ import annotations

import fcntl
import hashlib
import time
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any


def relay_resource(port: str, channel: int) -> str:
    return f"relay:{Path(port).resolve()}:{channel}"


def check_board_binding(cfg: dict[str, Any]) -> None:
    """Validate the board assignment before taking hardware actions."""
    boards = cfg["boards"]
    board_id = cfg["board_id"]
    if board_id and board_id not in boards:
        raise SystemExit(f"unknown board {board_id!r}")
    if not board_id and cfg["boot_source"] in ("local_fit", "tftp_fit"):
        raise SystemExit("FIT boot requires a registered board")

    console = Path(cfg["serial_port"]).resolve()
    relay = (
        relay_resource(cfg["power_serial"], cfg["power_channel"])
        if cfg["power_serial"]
        else None
    )
    for name, board in boards.items():
        same_console = console == Path(board["serial"]).resolve()
        same_relay = relay == relay_resource(
            board["power_serial"], board["power_channel"]
        )
        if name != board_id:
            if same_console or same_relay:
                raise SystemExit(
                    f"{cfg['bid']}: console or relay channel reserved for {name}"
                )
            continue
        if not (same_console and same_relay and cfg["bid"] in board["allowed_bids"]):
            raise SystemExit(f"{cfg['bid']}: wiring or BID does not match {name}")
        if board.get("power_cycle_allowed") is not True:
            reason = board.get("maintenance_reason") or "power cycling is suspended"
            raise SystemExit(f"{name} is in maintenance ({reason})")


@contextmanager
def board_lease(
    cfg: dict[str, Any],
    directory: Path = Path("/run/lock/hvisor-ci"),
    timeout: float = 300.0,
) -> Iterator[None]:
    """Hold the board, console, relay channel and deploy paths through cleanup."""
    resources = {
        f"board:{cfg['board_ip'] or cfg['bid']}",
        f"serial:{Path(cfg['serial_port']).resolve()}",
        f"tftp:{Path(cfg['tftp_dir']).resolve()}",
        f"staging:{Path(cfg['staging_dir']).resolve()}",
    }
    if cfg.get("board_id"):
        resources.add(f"board-id:{cfg['board_id']}")
    if cfg["power_serial"]:
        resources.add(relay_resource(cfg["power_serial"], cfg["power_channel"]))

    directory.mkdir(parents=True, exist_ok=True)
    deadline = time.monotonic() + timeout
    ordered = sorted(resources)
    print(f"[board lease] requesting {', '.join(ordered)}", flush=True)
    with ExitStack() as files:
        # All jobs acquire these locks in the same order. Keep the files on
        # disk so a waiter and the next owner always lock the same inode.
        for resource in ordered:
            key = hashlib.sha256(resource.encode()).hexdigest()
            lock = files.enter_context((directory / key).open("a"))
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError(
                            f"timed out acquiring board resource {resource}"
                        )
                    time.sleep(min(0.25, remaining))
        print("[board lease] acquired", flush=True)
        yield
