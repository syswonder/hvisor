import re
import tempfile
import unittest
from pathlib import Path

from ci_resources import load_policy
from ci_scheduler import order_bids
from discover_platforms import discover


ROOT = Path(__file__).resolve().parents[2]
EXPECTED_TESTS = {
    "aarch64/phytium-pi",
    "aarch64/qemu-gicv3",
    "riscv64/qemu-plic",
    "x86_64/qemu",
    "x86_64/qemu_asterinas",
}


class MatrixContractTests(unittest.TestCase):
    def test_discover_targets_from_defconfigs(self):
        with tempfile.TemporaryDirectory() as tmp:
            platform_dir = Path(tmp)
            for bid in ("riscv64/new-board", "aarch64/another-board"):
                kconfig = platform_dir / bid / "kconfig"
                kconfig.mkdir(parents=True)
                (kconfig / "defconfig").touch()
            (platform_dir / "aarch64/placeholder").mkdir()
            self.assertEqual(
                [item["bid"] for item in discover(platform_dir)],
                ["aarch64/another-board", "riscv64/new-board"],
            )

    def test_integration_variants_map_to_discovered_compile_targets(self):
        text = (ROOT / "Jenkinsfile").read_text()
        bids = {item["bid"] for item in discover()}
        ci_config = (ROOT / "jenkins/ci.yaml").read_text()
        test_bids = set(re.findall(r"^  - bid: (\S+)\s*$", ci_config, re.M))
        self.assertEqual(test_bids, EXPECTED_TESTS)
        self.assertEqual(test_bids - bids, {"x86_64/qemu_asterinas"})
        self.assertRegex(
            ci_config, r"(?m)^  - bid: x86_64/qemu_asterinas\n    platform_board: qemu$"
        )
        policy = load_policy(ROOT / "jenkins/resource_policy.json")
        ordered = order_bids(sorted(test_bids), policy["priority_bids"])
        self.assertEqual(set(ordered), EXPECTED_TESTS)
        self.assertIn("publishGithubCheckInProgress('linter')", text)
        self.assertIn("publishGithubCheckInProgress('license-checker')", text)
        self.assertIn("Build in-tree hvisor-tool", text)


if __name__ == "__main__":
    unittest.main()
