import hashlib
import json
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

from rk3588_fit import pack_fit


@unittest.skipUnless(
    all(shutil.which(t) for t in ("dtc", "fdtput", "fdtget", "mkimage", "dumpimage")),
    "requires device-tree-compiler and u-boot-tools",
)
class FitPackagingTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.kernel = self.root / "Image"
        self.kernel.write_bytes(b"fixed Linux")
        self.dtb = self.root / "root.dtb"
        subprocess.run(
            ["dtc", "-I", "dts", "-O", "dtb", "-o", self.dtb],
            input=b"""/dts-v1/;
/ {
    compatible = "rockchip,rk3588-nj-v10";
    chosen { bootargs = "rootwait"; };
    gpu@fb000000 { status = "okay"; };
    reserved-memory { hvisor@480000 { reg = <0 0x480000 0 0x8f80000>; }; };
};""",
            check=True,
            stderr=subprocess.PIPE,
        )
        self.config = {
            "zone0_image": str(self.kernel),
            "zone0_dtb": str(self.dtb),
            "tftp_fit": {
                "kernel_sha256": hashlib.sha256(self.kernel.read_bytes()).hexdigest(),
                "disable_nodes": ["/gpu@fb000000"],
                "dtb_sha256": hashlib.sha256(self.dtb.read_bytes()).hexdigest(),
            },
        }

    def pack(self, raw=b"this PR", end=0x5000000):
        return pack_fit(self.root, self.config, raw, end, "a" * 40)

    def test_zone1_requires_reserved_ram_and_pinned_initramfs(self):
        self.config["cases"] = ["zone1_start"]
        self.config["zone1_image"] = str(self.kernel)
        pins = self.config["tftp_fit"]
        pins["zone1_sha256"] = "0" * 64
        node = "/reserved-memory/nonroot@40000000"
        subprocess.run(["fdtput", "-c", self.dtb, node], check=True)
        subprocess.run(
            ["fdtput", "-tx", self.dtb, node, "reg", "0", "40000000", "0", "1000"],
            check=True,
        )
        pins["dtb_sha256"] = hashlib.sha256(self.dtb.read_bytes()).hexdigest()
        with self.assertRaisesRegex(ValueError, "not reserved"):
            self.pack()
        subprocess.run(
            ["fdtput", "-tx", self.dtb, node, "reg", "0", "40000000", "0", "40000000"],
            check=True,
        )
        subprocess.run(["fdtput", self.dtb, node, "no-map"], check=True)
        pins["dtb_sha256"] = hashlib.sha256(self.dtb.read_bytes()).hexdigest()
        with self.assertRaisesRegex(ValueError, "kernel mismatch"):
            self.pack()

        pins["zone1_sha256"] = pins["kernel_sha256"]
        repo = Path(__file__).resolve().parents[2]
        for directory in ["jenkins", "platform"]:
            (self.root / directory).symlink_to(repo / directory)
        tools = self.root / "hvisor-tool/output"
        tools.mkdir(parents=True)
        for name in ("hvisor", "hvisor.ko"):
            (tools / name).write_bytes(b"current checkout")
        meta = self.pack()
        bundle = self.root / ".tftp-staging/zone1.tgz"
        self.assertEqual(
            hashlib.sha256(bundle.read_bytes()).hexdigest(), meta["zone1_bundle_sha256"]
        )
        with tarfile.open(bundle) as archive:
            self.assertEqual(
                archive.extractfile("hvisor.ko").read(), b"current checkout"
            )
            guest = json.load(archive.extractfile("zone1-linux.json"))
            self.assertEqual(guest["cpus"], [2, 3])
            self.assertEqual(
                [r["type"] for r in guest["memory_regions"]], ["ram", "virtio"]
            )
            config = json.load(archive.extractfile("zone1-linux-virtio.json"))
            self.assertEqual(
                [d["type"] for d in config["zones"][0]["devices"]], ["console"]
            )
            dtb = self.root / "guest.dtb"
            dtb.write_bytes(archive.extractfile("zone1-linux.dtb").read())
        marker = subprocess.check_output(
            ["fdtget", dtb, "/chosen", "hvisor,ci-guest"], text=True
        )
        self.assertEqual(marker.strip(), meta["marker"])

    def test_packed_fit_contains_this_raw_payload_and_boot_marker(self):
        meta = self.pack()
        fit = self.root / ".tftp-staging/fitImage"
        self.assertEqual(
            meta["fit_sha256"], hashlib.sha256(fit.read_bytes()).hexdigest()
        )
        self.assertEqual(meta["size"], fit.stat().st_size)
        for i in range(3):
            subprocess.run(
                [
                    "dumpimage",
                    "-T",
                    "flat_dt",
                    "-p",
                    str(i),
                    "-o",
                    self.root / str(i),
                    fit,
                ],
                check=True,
                stdout=subprocess.PIPE,
            )
        self.assertEqual((self.root / "0").read_bytes(), b"fixed Linux")
        self.assertEqual((self.root / "2").read_bytes(), b"this PR")
        chosen = subprocess.check_output(
            [
                "fdtget",
                self.root / "1",
                "/chosen",
                "hvisor,ci-build",
                "/chosen",
                "bootargs",
            ],
            text=True,
        )
        for dtb, status in ((self.root / "1", "disabled"), (self.dtb, "okay")):
            self.assertEqual(
                subprocess.check_output(
                    ["fdtget", dtb, "/gpu@fb000000", "status"], text=True
                ).strip(),
                status,
            )
        self.assertEqual(chosen.splitlines(), [meta["marker"], "rootwait"])
        self.assertIn(
            meta["marker"],
            subprocess.check_output(
                ["fdtget", fit, "/images/hvisor", "description"],
                text=True,
            ),
        )

    def test_stale_or_incompatible_inputs_never_produce_a_fit(self):
        for change, expected in (
            ({"raw": b"\x27\x05\x19\x56uImage"}, "raw"),
            ({"end": 0x9400001}, "reserved"),
        ):
            with (
                self.subTest(change=change),
                self.assertRaisesRegex(ValueError, expected),
            ):
                self.pack(**change)
        self.kernel.write_bytes(b"changed kernel")
        with self.assertRaisesRegex(ValueError, "kernel_sha256"):
            self.pack()
        self.assertFalse((self.root / ".tftp-staging/fitImage").exists())

    def test_failed_repack_invalidates_previous_manifest(self):
        self.pack()
        self.dtb.write_bytes(b"wrong board")
        with self.assertRaisesRegex(ValueError, "dtb_sha256"):
            self.pack()
        self.assertFalse((self.root / "logs/rk3588-fit.json").exists())
