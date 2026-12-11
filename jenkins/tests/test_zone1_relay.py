import os
import pty
import select
import subprocess
import termios
import time
import tty
import unittest
from contextlib import ExitStack
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "check_serial.sh"


class Zone1RelayTests(unittest.TestCase):
    def read_until(self, fd: int, marker: bytes) -> bytes:
        deadline = time.monotonic() + 5
        output = b""
        while (remaining := deadline - time.monotonic()) > 0:
            if not select.select([fd], [], [], remaining)[0]:
                break
            output += os.read(fd, 4096)
            if marker in output:
                return output
        self.fail(f"missing relay marker {marker!r} in {output!r}")

    def test_zone1_input_output_and_terminal_restore(self):
        for delay in ("0", "0.02"):
            with self.subTest(delay=delay), ExitStack() as stack:
                zone0, zone0_tty = pty.openpty()
                zone1, zone1_tty = pty.openpty()
                for fd in (zone0, zone0_tty, zone1, zone1_tty):
                    stack.callback(os.close, fd)
                tty.setraw(zone1_tty)
                original_zone0 = termios.tcgetattr(zone0_tty)
                original_zone1 = termios.tcgetattr(zone1_tty)
                with subprocess.Popen(
                    [
                        "sh",
                        str(SCRIPT),
                        "--relay",
                        os.ttyname(zone1_tty),
                        "test",
                        delay,
                    ],
                    stdin=zone0_tty,
                    stdout=zone0_tty,
                    stderr=zone0_tty,
                ) as relay:
                    try:
                        self.read_until(zone0, b"__HV_PTY_READY_test")
                        os.write(zone0, b"echo 42\n\n")
                        self.read_until(zone1, b"echo 42\n\n")
                        os.write(zone1, b"42\n")
                        self.read_until(zone0, b"42")
                        os.write(zone0, b"__HV_PTY_STOP_test\n")
                        self.read_until(zone0, b"__HV_PTY_CLOSED_test")
                        self.assertEqual(relay.wait(timeout=5), 0)
                    finally:
                        if relay.poll() is None:
                            relay.terminate()
                self.assertEqual(termios.tcgetattr(zone0_tty), original_zone0)
                self.assertEqual(termios.tcgetattr(zone1_tty), original_zone1)
