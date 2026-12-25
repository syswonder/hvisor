import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from board_lease import board_lease, check_board_binding

JENKINS_DIR = Path(__file__).resolve().parents[1]


class BoardLeaseTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.locks = self.root / "locks"
        self.cfg = {
            "bid": "aarch64/board-a",
            "board_ip": "192.0.2.1",
            "serial_port": str(self.root / "tty-a"),
            "power_serial": str(self.root / "relay"),
            "power_channel": 1,
            "tftp_dir": str(self.root / "tftp-a"),
            "staging_dir": str(self.root / "staging-a"),
        }

    def test_aliased_console_wait_and_partial_acquisition_release(self):
        alternate = self.root / "tty-by-path"
        alternate.symlink_to(self.cfg["serial_port"])
        other = {
            **self.cfg,
            "board_ip": "192.0.2.2",
            "serial_port": str(alternate),
            "power_channel": 2,
            "tftp_dir": str(self.root / "tftp-b"),
            "staging_dir": str(self.root / "staging-b"),
        }
        with board_lease(self.cfg, self.locks):
            with (
                self.assertRaisesRegex(TimeoutError, "serial:"),
                board_lease(other, self.locks, timeout=0),
            ):
                self.fail("second job acquired the same serial device")
            other["serial_port"] = str(self.root / "tty-b")
            other["power_channel"] = self.cfg["power_channel"]
            with (
                self.assertRaisesRegex(TimeoutError, "relay:"),
                board_lease(other, self.locks, timeout=0),
            ):
                self.fail("second job acquired the same relay channel")
            other["power_channel"] = 2
            with board_lease(other, self.locks, timeout=0):
                # The previous timeout released already-acquired locks. A
                # separate relay channel can be held while the first runs.
                pass

    def test_reserved_relay_rejects_another_bid_even_when_idle(self):
        alternate = self.root / "relay-by-id"
        alternate.symlink_to(self.cfg["power_serial"])
        cfg = {
            **self.cfg,
            "bid": "aarch64/board-b",
            "board_id": "",
            "boot_source": "tftp",
            "serial_port": str(self.root / "tty-b"),
            "power_serial": str(alternate),
            "boards": {
                "board-a": {
                    "serial": self.cfg["serial_port"],
                    "power_serial": self.cfg["power_serial"],
                    "power_channel": 1,
                    "allowed_bids": ["aarch64/board-a"],
                    "power_cycle_allowed": True,
                },
            },
        }
        with self.assertRaisesRegex(SystemExit, "reserved for board-a"):
            check_board_binding(cfg)
        cfg["board_id"] = "board-a"
        cfg["serial_port"] = self.cfg["serial_port"]
        with self.assertRaisesRegex(SystemExit, "wiring or BID does not match board-a"):
            check_board_binding(cfg)
        cfg["bid"] = "aarch64/board-a"
        check_board_binding(cfg)
        # Different hardware can continue to use the same controller.
        cfg.update(board_id="", power_channel=2, serial_port=str(self.root / "tty-b"))
        check_board_binding(cfg)

    def test_abort_releases_locks_for_another_process(self):
        ready = self.root / "ready"
        child_code = """
import json, signal, sys, time
from pathlib import Path
from board_lease import board_lease, check_board_binding

def interrupt(signum, frame):
    raise SystemExit(128 + signum)

signal.signal(signal.SIGTERM, interrupt)
cfg, directory, ready = sys.argv[1:]
with board_lease(json.loads(cfg), Path(directory)):
    Path(ready).touch()
    time.sleep(30)
"""
        with subprocess.Popen(
            [
                sys.executable,
                "-c",
                child_code,
                json.dumps(self.cfg),
                str(self.locks),
                str(ready),
            ],
            env={**os.environ, "PYTHONPATH": str(JENKINS_DIR)},
            stdout=subprocess.DEVNULL,
        ) as proc:
            try:
                deadline = time.monotonic() + 5
                while not ready.exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertTrue(ready.exists())
                with (
                    self.assertRaisesRegex(TimeoutError, "board:"),
                    board_lease(self.cfg, self.locks, timeout=0),
                ):
                    self.fail("second process acquired the same board")
                proc.terminate()
                self.assertEqual(proc.wait(timeout=5), 128 + signal.SIGTERM)
                with board_lease(self.cfg, self.locks, timeout=0):
                    pass
            finally:
                if proc.poll() is None:
                    proc.kill()
