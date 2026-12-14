import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "check_serial.sh"


class CheckSerialTests(unittest.TestCase):
    def test_delayed_prompt_does_not_require_fractional_sleep(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            pts = root / "pts"
            pts.touch()
            sleep = root / "sleep"
            sleep.write_text(
                "#!/bin/sh\n"
                'if [ "$1" != 1 ]; then\n'
                "    echo 'decimal_len > 0 assertion failed' >&2\n"
                "    exit 134\n"
                "fi\n"
                '[ "$LC_ALL" = C ] && touch slept\n',
                encoding="utf-8",
            )
            timeout = root / "timeout"
            timeout.write_text(
                "#!/bin/sh\n"
                "if [ -e slept ]; then\n"
                "    printf 'root@zone1:/#\\r\\n'\n"
                "else\n"
                "    echo 'Booting Zone 1'\n"
                "fi\n",
                encoding="utf-8",
            )
            for command in (sleep, timeout):
                command.chmod(0o755)

            report = root / "console.log"
            result = subprocess.run(
                ["sh", str(SCRIPT), str(pts), str(report), "5"],
                cwd=root,
                env={**os.environ, "PATH": f"{root}:{os.environ['PATH']}"},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Booting Zone 1", report.read_text())
            self.assertIn("root@zone1:/#", report.read_text())
