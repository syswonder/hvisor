import tempfile
import unittest
from pathlib import Path

from ci_config import load_ci
from ci_resources import load_policy
from ci_scheduler import order_bids
from discover_platforms import discover


ROOT = Path(__file__).resolve().parents[2]
SEAWAY_BID = "aarch64/rk3588-seaway-smoke"
EXPECTED_TESTS = {
    SEAWAY_BID,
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

    def test_integration_matrix_and_compile_target_mapping(self):
        text = (ROOT / "Jenkinsfile").read_text()
        bids = {item["bid"] for item in discover()}
        ci_config = {entry["bid"]: entry for entry in load_ci()["bids"]}
        test_bids = {
            bid
            for bid, entry in ci_config.items()
            if "tests" in entry and entry["tests"].get("enabled") is not False
        }
        self.assertEqual(test_bids, EXPECTED_TESTS)
        self.assertEqual(test_bids - bids, {"x86_64/qemu_asterinas", SEAWAY_BID})
        self.assertEqual(ci_config["x86_64/qemu_asterinas"]["platform_board"], "qemu")
        policy = load_policy(ROOT / "jenkins/resource_policy.json")
        ordered = order_bids(sorted(test_bids), policy["priority_bids"])
        self.assertEqual(set(ordered), EXPECTED_TESTS)
        self.assertEqual(ordered[0], SEAWAY_BID)
        self.assertIn("publishGithubCheckInProgress('linter')", text)
        self.assertIn("publishGithubCheckInProgress('license-checker')", text)
        self.assertIn("Build in-tree hvisor-tool", text)

    def test_seaway_smoke_uses_preinstalled_fit_and_reused_relay(self):
        ci_config = {entry["bid"]: entry for entry in load_ci()["bids"]}
        entry = ci_config[SEAWAY_BID]
        self.assertNotIn("build_args", entry)
        self.assertIs(entry["tests"]["enabled"], True)
        self.assertIs(ci_config["aarch64/phytium-pi"]["tests"]["enabled"], False)
        self.assertEqual(entry["tests"]["power_channel"], 3)
        self.assertEqual(entry["tests"]["mode"], "board")
        self.assertEqual(entry["tests"]["boot_source"], "local_fit")
        self.assertEqual(entry["tests"]["cases"], ["zone0_start", "login"])


if __name__ == "__main__":
    unittest.main()
