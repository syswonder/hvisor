import argparse
import queue
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from board_flow import board_login, boot_board_zone0
from ci_config import bid_log_name, load_ci
from ci_runner import load_runtime_config, main, zone0_start
from terminal import (
    Terminal,
    TerminalBackend,
    TerminalCommandError,
    TerminalTimeoutError,
)

BID = "aarch64/rk3588-seaway-smoke"
FIRMWARE = b"\r\nDDR d5483af87d cym 23/11/23-16:15:24,fwver: v1.15\r\n"
SHELL = b"\r\n\x1b[?2004hroot@SeawayHyper:~# "


class BoardConsole(TerminalBackend):
    def __init__(self, fail_at=""):
        self.output = queue.Queue()
        self.inputs = []
        self.fail_at = fail_at

    def open(self):
        pass

    def close(self):
        pass

    def flush_input(self):
        pass

    def read(self, max_bytes=4096):
        try:
            return self.output.get(timeout=0.01)
        except queue.Empty:
            return b""

    def write(self, data):
        self.inputs.append(data)
        if data == b"systemctl reboot\n":
            self.output.put(FIRMWARE)
        elif data == b"\x03":
            self.output.put(b"\r\n=> ")
        elif data.startswith(b"if "):
            marker = re.search(rb"__CI_UBOOT_[0-9a-f]+", data)[0]
            status = b"1" if self.fail_at.encode() in data and self.fail_at else b"0"
            self.output.put(data + b"\r\n" + marker + b":" + status + b"\r\n=> ")
        elif data.startswith(b"bootm "):
            self.output.put(SHELL)
        elif marker := re.search(rb"__HV_M_[0-9a-f]+", data):
            status = (
                b"1" if self.fail_at == "sha256sum" and b"sha256sum" in data else b"0"
            )
            result = b"root\r\n" if data.startswith(b"id -un") else b""
            self.output.put(data + result + marker[0] + b":" + status + SHELL)
        else:
            raise AssertionError(f"unexpected serial input: {data!r}")


class LocalFitSmokeTests(unittest.TestCase):
    def setUp(self):
        self.args = argparse.Namespace(bid=BID, deploy_tftp=False)

    def open_console(self, fail_at="", cold_boot=FIRMWARE + SHELL):
        backend = BoardConsole(fail_at=fail_at)
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        terminal = self.enterContext(
            Terminal(backend, log_path=root / "console.log", console=False)
        )
        self.enterContext(
            patch(
                "board_flow.board_power_cycle",
                side_effect=lambda cfg: backend.output.put(cold_boot),
            )
        )
        return terminal, backend

    def test_incomplete_relay_config_is_rejected_before_hardware_access(self):
        ci = load_ci()
        entry = next(entry for entry in ci["bids"] if entry["bid"] == BID)
        del entry["tests"]["power_channel"]
        with (
            patch("ci_runner.load_ci", return_value=ci),
            self.assertRaisesRegex(
                SystemExit, "verified power_serial and power_channel"
            ),
        ):
            load_runtime_config(self.args)

    def test_local_fit_disallows_tftp_deploy(self):
        cfg = load_runtime_config(self.args)
        self.args.deploy_tftp = True
        with (
            patch("ci_runner.parse_args", return_value=self.args),
            patch("ci_runner.load_runtime_config", return_value=cfg),
            self.assertRaisesRegex(SystemExit, "incompatible with local FIT boot"),
        ):
            main()

    def test_seaway_console_uses_a_distinct_archive_path(self):
        cfg = load_runtime_config(self.args)
        cfg["workspace"] = Path(self.enterContext(tempfile.TemporaryDirectory()))
        cfg["console_log"] = cfg["workspace"] / "logs" / bid_log_name(cfg["bid"])
        with (
            patch("ci_runner.Terminal.from_serial") as from_serial,
            patch("ci_runner.boot_board_zone0_with_retry"),
        ):
            self.assertEqual(zone0_start(cfg, None), 0)
        self.assertEqual(
            from_serial.call_args.kwargs["log_path"],
            cfg["workspace"] / "logs/aarch64__rk3588-seaway-smoke.log",
        )

    def test_default_boot_then_restart_into_the_verified_fit(self):
        cfg = load_runtime_config(self.args)
        terminal, backend = self.open_console()
        boot_board_zone0(cfg, terminal)
        self.assertEqual(board_login(cfg, terminal), 0)
        sent = backend.inputs
        self.assertIn(b"  /root/fitImage' | sha256sum -c -", sent[0])
        self.assertIn(cfg["local_fit"]["sha256"].encode(), sent[0])
        restart = sent.index(b"systemctl reboot\n")
        self.assertEqual(sent[restart + 1], b"\x03")
        self.assertTrue(
            any(
                line.startswith(b"if ext4load mmc 0:6 0x20000000 /root/fitImage;")
                for line in sent
            )
        )
        self.assertTrue(
            any(
                line.startswith(b"if imxtract 0x20000000 root_linux 0x09400000;")
                for line in sent
            )
        )
        self.assertIn(b"bootm 0x20000000 -\n", sent)
        self.assertTrue(sent[-1].startswith(b"sync;"))

    def test_shell_prompt_without_power_cycle_firmware_is_rejected(self):
        cfg = load_runtime_config(self.args)
        cfg["uboot_prompt_timeout"] = 0.2
        terminal, backend = self.open_console(cold_boot=SHELL)
        with self.assertRaisesRegex(TerminalTimeoutError, "after relay power cycle"):
            boot_board_zone0(cfg, terminal)
        self.assertEqual(backend.inputs, [])

    def test_bad_fit_checksum_never_restarts_the_board(self):
        cfg = load_runtime_config(self.args)
        terminal, backend = self.open_console(fail_at="sha256sum")
        with self.assertRaisesRegex(TerminalCommandError, "sha256sum"):
            boot_board_zone0(cfg, terminal)
        self.assertNotIn(b"systemctl reboot\n", backend.inputs)

    def test_failed_image_load_never_runs_bootm(self):
        cfg = load_runtime_config(self.args)
        terminal, backend = self.open_console(fail_at="ext4load")
        with self.assertRaisesRegex(TerminalCommandError, "ext4load"):
            boot_board_zone0(cfg, terminal)
        self.assertFalse(any(line.startswith(b"bootm ") for line in backend.inputs))


if __name__ == "__main__":
    unittest.main()
