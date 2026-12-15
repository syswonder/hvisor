import io
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

from check_log_severity import check_log


class ConsoleLogChecks(unittest.TestCase):
    def test_warnings_and_boot_arguments_do_not_fail(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            redirect_stdout(io.StringIO()) as out,
        ):
            log = Path(tmp) / "console.log"
            log.write_text(
                "\x1b[33m[WARN  0]\x1b[m retrying\n"
                "[    0.012345] WARN  CPU0 hvisor: (hvisor::zone:12) retrying\n"
                "[    0.01] Kernel command line: root=/dev/vda panic=10\n"
                "mode-panic = <0x5242c307>;\n"
                "Err:   serial,vidconsole\n"
                "TFTP error: Access violation\n",
                encoding="utf-8",
            )
            self.assertEqual(check_log(log), 0)
            self.assertIn("WARN=2", out.getvalue())

    def test_each_fatal_marker_fails_the_check(self):
        messages = (
            "\x1b[31m[ERROR  0]\x1b[m invalid CPU",
            "[   35.012345] ERROR CPU1 hvisor: (hvisor::zone:12) invalid CPU",
            "[ERR] failed",
            "[CRIT] unrecoverable",
            "CRIT: unrecoverable",
            "Kernel panic - not syncing: mount failed",
            "[    1.25] Oops: 0002 [#1] SMP",
            "[    1.26] BUG: unable to handle kernel NULL pointer dereference",
            "thread 'guest' panicked at src/guest.rs:1:2",
            "[PANIC] stopped",
        )
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            log = Path(tmp) / "console.log"
            for message in messages:
                with self.subTest(message=message):
                    log.write_text(message + "\n", encoding="utf-8")
                    self.assertEqual(check_log(log), 1)

    def test_missing_and_empty_logs_fail_the_check(self):
        with tempfile.TemporaryDirectory() as tmp, redirect_stderr(io.StringIO()):
            log = Path(tmp) / "console.log"
            self.assertEqual(check_log(log), 1)
            log.touch()
            self.assertEqual(check_log(log), 1)
