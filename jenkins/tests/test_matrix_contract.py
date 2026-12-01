import re
import unittest
from pathlib import Path

from ci_resources import load_policy
from ci_scheduler import order_bids


ROOT = Path(__file__).resolve().parents[2]
# The original 21 checks covered 20 compile targets and one QEMU test variant.
EXPECTED_COMPILE_BIDS = [
    "aarch64/imx8mp",
    "aarch64/jeston-orin",
    "aarch64/ok6254-c",
    "aarch64/phytium-pi",
    "aarch64/qemu-gicv2",
    "aarch64/qemu-gicv3",
    "aarch64/rk3568",
    "aarch64/rk3588",
    "aarch64/sysoul_x3300",
    "aarch64/zcu102",
    "loongarch64/ls3a5000",
    "loongarch64/ls3a6000",
    "riscv64/hifive-premier-p550",
    "riscv64/megrez",
    "riscv64/qemu-aia",
    "riscv64/qemu-plic",
    "riscv64/ur-dp1000",
    "x86_64/ecx-2300f-peg",
    "x86_64/nuc14mnk",
    "x86_64/qemu",
]
EXPECTED_TESTS = {
    "aarch64/phytium-pi",
    "aarch64/qemu-gicv3",
    "riscv64/qemu-plic",
    "x86_64/qemu",
    "x86_64/qemu_asterinas",
}


class MatrixContractTests(unittest.TestCase):
    def test_original_compile_targets_and_integration_variants(self):
        text = (ROOT / "Jenkinsfile").read_text()
        bids = (ROOT / "jenkins/compile-bids.txt").read_text().splitlines()
        self.assertEqual(bids, EXPECTED_COMPILE_BIDS)
        for bid in bids:
            self.assertTrue((ROOT / "platform" / bid / "kconfig/defconfig").is_file())
        ci_config = (ROOT / "jenkins/ci.yaml").read_text()
        test_bids = set(re.findall(r"^  - bid: (\S+)\s*$", ci_config, re.M))
        self.assertEqual(test_bids, EXPECTED_TESTS)
        self.assertEqual(test_bids - set(bids), {"x86_64/qemu_asterinas"})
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
