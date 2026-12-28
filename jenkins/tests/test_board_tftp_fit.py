import argparse
import hashlib
import json
import os
import re
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import patch

from board_flow import boot_board_zone0_with_retry
from ci_config import load_ci
from ci_runner import load_runtime_config, main
from rk3588_fit import publish_fit
from terminal import Terminal, TerminalCommandError, TerminalTimeoutError
from test_board_local_fit import FIRMWARE, SHELL, BoardConsole

BID = "aarch64/rk3588-seaway"


class NetworkConsole(BoardConsole):
    def __init__(self, meta, fault):
        super().__init__(fault)
        self.meta = meta

    def write(self, data):
        if data.startswith(b"if "):
            self.inputs.append(data)
            token = re.search(rb"__CI_UBOOT_[0-9a-f]+", data)[0]
            reply = b""
            if b"fdt print / compatible" in data:
                reply = b'compatible = "rockchip,rk3588"'
            elif b"fdt print gpio1 reg" in data:
                reply = b"reg = <0x00000000 0xfec20000 0x00000000 0x00000100>"
            elif b"md.l fec20078" in data:
                reply = b"fec20078: 0101157c"
            elif b"md.l fd5f8024" in data:
                reply = (
                    b"fd5f8024: 00000150"
                    if self.fail_at == "mux"
                    else b"fd5f8024: 00000050"
                )
            elif b"md.l fec20070" in data:
                reply = b"fec20070: e303f7ce"
            elif data.startswith(b"if tftp "):
                if self.fail_at == "missing":
                    self.output.put(
                        data
                        + b"TFTP error: File not found\r\n"
                        + token
                        + b":1\r\n=> "
                        + SHELL
                    )
                    return
                size = self.meta["size"] - int(self.fail_at == "short")
                reply = f"Bytes transferred = {size} ({size:x} hex)".encode()
            elif data.startswith(b"if crc32 "):
                crc = "deadbeef" if self.fail_at == "crc" else self.meta["crc32"]
                reply = b"CRC32 for 20000000 ... 2000000f ==> " + crc.encode()
            self.output.put(data + reply + b"\r\n" + token + b":0\r\n=> ")
        elif data.startswith(b"bootm "):
            self.inputs.append(data)
            output = b"Description:  " + self.meta["marker"].encode() + b"\r\n"
            if self.fail_at == "old-fit":
                output = b"Description:  Hypervisor\r\n"
            output += b"Hash value:   " + b"b" * 64 + b"\r\n"
            output += b"Starting kernel ...\r\nHello, start HVISOR at 0x500000!\r\n"
            if self.fail_at == "abort":
                output += b"Synchronous Abort\r\n"
            if self.fail_at == "panic":
                output += b"panic occurred: PanicInfo { message: root zone has some error }\r\n"
            if self.fail_at == "old":
                output += FIRMWARE
            if self.fail_at == "silent":
                return
            self.output.put(output + SHELL)
        elif b"/proc/device-tree/chosen/hvisor,ci-build" in data:
            self.inputs.append(data)
            token = re.search(rb"__HV_M_[0-9a-f]+", data)[0]
            stamp = b"old" if self.fail_at == "stale" else self.meta["marker"].encode()
            self.output.put(data + stamp + b"\r\n" + token + b":0\r\n" + SHELL)
        else:
            super().write(data)


class TftpFitTests(unittest.TestCase):
    def setUp(self):
        self.args = argparse.Namespace(bid=BID, deploy_tftp=True)
        self.workspace = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def config(self):
        cfg = load_runtime_config(self.args)
        cfg["workspace"] = self.workspace
        cfg["tftp_dir"] = str(self.workspace / "tftp/seaway")
        return cfg

    def test_fit_mode_never_uses_previous_deployment(self):
        cfg = self.config()
        self.assertEqual(cfg["board"], "rk3588")
        self.assertEqual(cfg["retry_zone0"], 0)
        self.args.deploy_tftp = False
        with (
            patch("ci_runner.parse_args", return_value=self.args),
            self.assertRaisesRegex(SystemExit, "requires --deploy-tftp"),
        ):
            main()

    def test_incomplete_network_settings_rejected_before_power(self):
        ci = load_ci()
        tests = next(entry["tests"] for entry in ci["bids"] if entry["bid"] == BID)
        del tests["deploy"]["host_ip"]
        with (
            patch("ci_runner.load_ci", return_value=ci),
            self.assertRaisesRegex(SystemExit, "host_ip"),
        ):
            self.config()

    def stage(self):
        data = b"one verified fit"
        meta = {
            "build": os.environ.get("BUILD_TAG", ""),
            "marker": "hv-aaaaaaaaaaaa-bbbbbbbbbbbb-cccccccccccc",
            "hvisor_sha256": "b" * 64,
            "fit_sha256": hashlib.sha256(data).hexdigest(),
            "size": len(data),
            "crc32": f"{zlib.crc32(data):08x}",
            "hv_end": "0x4a6e000",
        }
        (self.workspace / "logs").mkdir()
        (self.workspace / "logs/rk3588-fit.json").write_text(json.dumps(meta))
        staging = self.workspace / ".tftp-staging"
        staging.mkdir()
        (staging / "fitImage").write_bytes(data)
        return meta

    def config_with_test_devices(self):
        cfg = self.config()
        cfg.update(serial_port="/dev/null", power_serial="/dev/zero")
        board = cfg["boards"][cfg["board_id"]]
        board.update(
            serial="/dev/null", power_serial="/dev/zero", power_cycle_allowed=True
        )
        return cfg

    def test_maintenance_blocks_both_bids_before_board_access(self):
        ci = load_ci()
        reason = "relay power is disconnected"
        ci["boards"]["rk3588-seaway"].update(
            power_cycle_allowed=False,
            maintenance_reason=reason,
        )
        for bid, deploy in ((BID, True), (BID + "-smoke", False)):
            args = argparse.Namespace(bid=bid, deploy_tftp=deploy)
            with (
                self.subTest(bid=bid),
                patch("ci_runner.parse_args", return_value=args),
                patch("ci_runner.load_ci", return_value=ci),
                patch("ci_runner.board_lease") as lease,
                patch("ci_runner.run_cases") as cases,
                patch("ci_runner.board_power_off") as power_off,
                self.assertRaisesRegex(SystemExit, rf"maintenance.*{reason}"),
            ):
                main()
            lease.assert_not_called()
            cases.assert_not_called()
            power_off.assert_not_called()

    def test_manually_occupied_console_never_cycles_power(self):
        cfg = self.config_with_test_devices()
        self.stage()
        Path(cfg["tftp_dir"]).parent.mkdir()
        with (
            patch("ci_runner.parse_args", return_value=self.args),
            patch("ci_runner.load_runtime_config", return_value=cfg),
            patch("ci_runner.signal.signal"),
            patch("ci_runner.board_lease"),
            patch(
                "ci_runner.subprocess.run",
                return_value=argparse.Namespace(returncode=0),
            ),
            patch("ci_runner.run_cases") as run,
            patch("ci_runner.board_power_off") as off,
            self.assertRaisesRegex(SystemExit, "console is busy"),
        ):
            main()
        run.assert_not_called()
        off.assert_not_called()

    def test_failed_run_releases_only_its_own_fit_after_power_off(self):
        cfg = self.config_with_test_devices()
        self.stage()
        directory = Path(cfg["tftp_dir"])
        directory.mkdir(parents=True)
        neighbor = directory / "baseline"
        neighbor.write_text("keep")
        events = []

        def record(event):
            target = directory.parent / cfg["fit_path"]
            self.assertEqual(target.read_bytes(), b"one verified fit")
            events.append(event)

        def fail(_cfg):
            record("run")
            raise RuntimeError("injected failure")

        with (
            patch("ci_runner.parse_args", return_value=self.args),
            patch("ci_runner.load_runtime_config", return_value=cfg),
            patch("ci_runner.signal.signal"),
            patch("ci_runner.board_lease"),
            patch(
                "ci_runner.subprocess.run",
                return_value=argparse.Namespace(returncode=1),
            ),
            patch("ci_runner.run_cases", side_effect=fail),
            patch(
                "ci_runner.close_board_terminal", side_effect=lambda _: record("close")
            ),
            patch("ci_runner.board_power_off", side_effect=lambda _: record("off")),
            self.assertRaisesRegex(RuntimeError, "injected failure"),
        ):
            main()
        self.assertEqual(events, ["run", "close", "off"])
        self.assertEqual(list(directory.iterdir()), [neighbor])
        self.assertEqual(neighbor.read_text(), "keep")

    def boot(self, fault=""):
        cfg = self.config()
        meta = self.stage()
        cfg.update(
            fit_meta=meta,
            fit_path="seaway/run-123/fitImage",
            uboot_step_timeout=0.4,
            uboot_prompt_timeout=0.3,
            uboot_autoboot_window=0.4,
            zone0_shell_timeout=0.4,
        )
        backend = self.backend = NetworkConsole(meta, fault)
        with (
            Terminal(
                backend, log_path=self.workspace / "uart.log", console=False
            ) as term,
            patch(
                "board_flow.board_power_cycle",
                side_effect=lambda _: backend.output.put(
                    FIRMWARE
                    + {
                        "recovery": b"boot mode: recovery (misc)\r\n",
                        "no-ethernet": b"Net:   No ethernet found.\r\n",
                    }.get(fault, b"")
                ),
            ),
        ):
            boot_board_zone0_with_retry(cfg, term)

    def test_no_ethernet_stops_before_phy_writes_or_transfer(self):
        with self.assertRaisesRegex(TerminalCommandError, "no Ethernet device"):
            self.boot("no-ethernet")
        self.assertFalse(any(data.startswith(b"if ") for data in self.backend.inputs))

    def test_synchronous_abort_fails_zone0_start(self):
        with self.assertRaisesRegex(TerminalCommandError, "Synchronous Abort"):
            self.boot("abort")

    def test_missing_download_stops_before_extract_even_if_old_shell_follows(self):
        with self.assertRaisesRegex(TerminalCommandError, "tftp"):
            self.boot("missing")
        self.assertFalse(
            any(b"imxtract" in cmd or b"bootm" in cmd for cmd in self.backend.inputs)
        )

    def test_recovery_mode_stops_before_network_setup(self):
        with self.assertRaisesRegex(TerminalCommandError, "recovery mode"):
            self.boot("recovery")
        self.assertTrue(self.backend.inputs)
        self.assertTrue(all(cmd == b"\x03" for cmd in self.backend.inputs))

    def test_incorrect_gpio_mux_stops_before_writes(self):
        with self.assertRaisesRegex(TerminalCommandError, "GPIO1_A6"):
            self.boot("mux")
        self.assertFalse(any(b"mw.l" in cmd for cmd in self.backend.inputs))

    def test_incomplete_transfer_never_runs_crc_or_extract(self):
        with self.assertRaisesRegex(TerminalCommandError, "length"):
            self.boot("short")
        self.assertFalse(
            any(b"crc32" in cmd or b"imxtract" in cmd for cmd in self.backend.inputs)
        )

    def test_wrong_crc_prevents_extract(self):
        with self.assertRaisesRegex(TerminalCommandError, "CRC32"):
            self.boot("crc")
        self.assertFalse(any(b"imxtract" in cmd for cmd in self.backend.inputs))

    def test_success_requires_current_fit_in_uboot_and_zone0(self):
        self.boot()
        sent = self.backend.inputs
        self.assertEqual(sent[0], b"\x03")
        self.assertTrue(any(b"setenv ethact ethernet@fe1b0000" in c for c in sent))
        self.assertTrue(
            any(
                b"tftp 0x20000000 192.168.30.200:seaway/run-123/fitImage" in c
                for c in sent
            )
        )
        self.assertIn(b"bootm 0x20000000 -\n", sent)
        self.assertIn(b"/proc/device-tree/chosen/hvisor,ci-build", sent[-1])

    def test_installed_system_after_a_reset_cannot_pass(self):
        with self.assertRaisesRegex(TerminalCommandError, "reset"):
            self.boot("old")

    def test_stale_linux_marker_cannot_pass(self):
        with self.assertRaisesRegex(TerminalCommandError, "marker"):
            self.boot("stale")

    def test_hvisor_panic_before_shell_is_a_failure(self):
        with self.assertRaisesRegex(TerminalCommandError, "panic"):
            self.boot("panic")

    def test_missing_shell_is_a_timeout(self):
        with self.assertRaises(TerminalTimeoutError):
            self.boot("silent")

    def test_old_uboot_description_cannot_pass(self):
        with self.assertRaisesRegex(TerminalCommandError, "marker"):
            self.boot("old-fit")

    def test_staged_fit_must_match_manifest_and_build(self):
        cfg = self.config()
        self.stage()
        path = Path(cfg["tftp_dir"])
        path.parent.mkdir()
        with (
            patch.dict(os.environ, BUILD_TAG="a-different-build"),
            self.assertRaisesRegex(ValueError, "staged FIT"),
            publish_fit(cfg),
        ):
            self.fail("stale build published")
        (self.workspace / ".tftp-staging/fitImage").write_bytes(b"not verified fit")
        with self.assertRaisesRegex(ValueError, "staged FIT"), publish_fit(cfg):
            self.fail("corrupt file published")
        self.assertFalse(path.exists())
