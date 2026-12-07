"""Host-wide leases for hardware used by the Jenkins board runner."""

from __future__ import annotations

import fcntl
import hashlib
import time
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any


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
    if cfg["power_serial"]:
        relay = Path(cfg["power_serial"]).resolve()
        resources.add(f"relay:{relay}:{cfg['power_channel']}")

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
