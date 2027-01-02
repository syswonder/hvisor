import tempfile
import unittest
from pathlib import Path

from ci_config import load_ci
from ci_resources import load_policy
from ci_scheduler import order_bids
from discover_platforms import discover

ROOT = Path(__file__).resolve().parents[2]
SEAWAY_BID = "aarch64/rk3588-seaway"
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

    def test_seaway_is_registered_for_tftp(self):
        ci_config = {entry["bid"]: entry for entry in load_ci()["bids"]}
        entry = ci_config[SEAWAY_BID]
        self.assertEqual(entry["platform_board"], "rk3588")
        self.assertIn("aarch64/rk3588", [item["bid"] for item in discover()])
        smoke = ci_config[SEAWAY_BID + "-smoke"]["tests"]
        self.assertIs(smoke["enabled"], False)
        self.assertEqual(smoke["boot_source"], "local_fit")
        for key in ("power_serial", "power_channel", "serial"):
            self.assertEqual(smoke[key], entry["tests"][key])
        self.assertIs(entry["tests"]["enabled"], True)
        self.assertNotIn("aarch64/phytium-pi", ci_config)
        board = load_ci()["boards"]["rk3588-seaway"]
        self.assertIs(board["power_cycle_allowed"], True)
        self.assertEqual(board["allowed_bids"], [SEAWAY_BID, SEAWAY_BID + "-smoke"])
        self.assertEqual(smoke["board_id"], entry["tests"]["board_id"])
        self.assertEqual(board["power_serial"], entry["tests"]["power_serial"])
        self.assertEqual(entry["tests"]["power_channel"], 3)
        self.assertEqual(entry["tests"]["mode"], "board")
        self.assertEqual(entry["tests"]["boot_source"], "tftp_fit")
        self.assertEqual(smoke["cases"], ["zone0_start", "login"])
        self.assertEqual(
            entry["tests"]["cases"],
            ["zone0_start", "login", "network_and_trans", "zone1_start"],
        )
        self.assertTrue(entry["tests"]["zone1_commands"])
        self.assertEqual(entry["tests"]["deploy"]["board_iface"], "eth1")


if __name__ == "__main__":
    unittest.main()
