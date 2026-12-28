"""Build the SEAWAY FIT in the isolated Jenkins cell, before taking the board lease."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import uuid
import zlib
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

from ci_config import get_bid_entry, load_ci


def pack_zone1(workspace: Path, tests: dict[str, Any], work: Path, marker: str) -> str:
    """Build the RAM-only guest from the RK3588 platform and this cell's tools."""
    root = work / "zone1"
    root.mkdir()
    platform = workspace / "platform/aarch64/rk3588"
    tools = workspace / "hvisor-tool/output"
    guest = Path(tests["zone1_image"]).read_bytes()
    if (
        not guest
        or hashlib.sha256(guest).hexdigest() != tests["tftp_fit"]["zone1_sha256"]
    ):
        raise ValueError("SEAWAY Zone 1 kernel mismatch")
    (root / "Image-zone1").write_bytes(guest)
    for name in ("hvisor", "hvisor.ko"):
        shutil.copy(tools / name, root / name)
    shutil.copy(workspace / "jenkins/check_serial.sh", root)
    shutil.copy(workspace / "jenkins/rk3588_zone1.sh", root / "boot_zone1.sh")

    # The guest has an initramfs. Keep only guest RAM and the virtio console.
    cfg = json.loads((platform / "configs/zone1-linux.json").read_text())
    backend = json.loads((platform / "configs/zone1-linux-virtio.json").read_text())
    (zone,) = backend["zones"]
    (console,) = [d for d in zone["devices"] if d["type"] == "console"]
    zone["devices"] = [console]
    (ram,) = [r for r in cfg["memory_regions"] if r["physical_start"] == "0x50000000"]
    (mmio,) = [
        r for r in cfg["memory_regions"] if r["physical_start"] == console["addr"]
    ]
    if ram["size"] != "0x25000000" or cfg["cpus"] != [2, 3]:
        raise ValueError("unexpected RK3588 guest memory or CPU assignment")
    cfg.update(
        memory_regions=[ram, mmio],
        interrupts=[console["irq"]],
        kernel_filepath="./Image-zone1",
    )
    (root / "zone1-linux.json").write_text(json.dumps(cfg))
    (root / "zone1-linux-virtio.json").write_text(json.dumps(backend))

    dtb = root / "zone1-linux.dtb"
    subprocess.run(
        [
            "dtc",
            "-I",
            "dts",
            "-O",
            "dtb",
            "-o",
            dtb,
            platform / "image/dts/zone1-linux.dts",
        ],
        check=True,
    )
    subprocess.run(["fdtput", "-r", dtb, "/virtio_mmio@ff9d0000"], check=True)
    subprocess.run(
        [
            "fdtput",
            "-ts",
            dtb,
            "/chosen",
            "bootargs",
            "console=hvc0 rdinit=/init cpuidle.off=1",
        ],
        check=True,
    )
    subprocess.run(
        ["fdtput", "-ts", dtb, "/chosen", "hvisor,ci-guest", marker], check=True
    )
    archive = workspace / ".tftp-staging/zone1.tgz"
    with tarfile.open(archive, "w:gz") as out:
        for path in sorted(root.iterdir()):
            out.add(path, arcname=path.name)
    return hashlib.sha256(archive.read_bytes()).hexdigest()


def pack_fit(
    workspace: Path, tests: dict[str, Any], raw: bytes, hv_end: int, commit: str
) -> dict[str, Any]:
    manifest = workspace / "logs/rk3588-fit.json"
    manifest.unlink(missing_ok=True)
    staging = workspace / ".tftp-staging"
    staging.mkdir(exist_ok=True)
    if not raw or raw.startswith(b"\x27\x05\x19\x56"):
        raise ValueError("expected raw hvisor, without a uImage header")
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("missing checkout commit")
    pins = tests["tftp_fit"]
    digest = hashlib.sha256(raw).hexdigest()
    marker = f"hv-{commit[:12]}-{digest[:12]}-{uuid.uuid4().hex[:12]}"
    with tempfile.TemporaryDirectory(dir=staging) as tmp:
        work = Path(tmp)
        for name, path, key in (
            ("Image", tests["zone0_image"], "kernel_sha256"),
            ("root.dtb", tests["zone0_dtb"], "dtb_sha256"),
        ):
            data = Path(path).read_bytes()
            if not data or hashlib.sha256(data).hexdigest() != pins[key]:
                raise ValueError(f"SEAWAY asset mismatch: {key}")
            (work / name).write_bytes(data)

        dtb = work / "root.dtb"
        compatible = subprocess.check_output(
            ["fdtget", dtb, "/", "compatible"], text=True
        )
        if "rockchip,rk3588-nj-v10" not in compatible.split():
            raise ValueError("expected the SEAWAY NJ V10 device tree")
        reg = subprocess.check_output(
            ["fdtget", "-tx", dtb, "/reserved-memory/hvisor@480000", "reg"], text=True
        )
        hi, start, size_hi, length = (int(cell, 16) for cell in reg.split())
        if (
            hi
            or size_hi
            or not start <= 0x500000 < hv_end <= start + length <= 0x9400000
        ):
            raise ValueError("hvisor outside reserved memory or overlapping root_linux")
        for node in pins["disable_nodes"]:
            subprocess.run(
                ["fdtput", "-t", "s", dtb, node, "status", "disabled"], check=True
            )
        subprocess.run(
            ["fdtput", "-t", "s", dtb, "/chosen", "hvisor,ci-build", marker],
            check=True,
        )
        (work / "hvisor.raw").write_bytes(raw)
        template = Path(__file__).with_suffix(".its").read_text()
        (work / "fit.its").write_text(template.replace("@MARKER@", marker))
        subprocess.run(["mkimage", "-f", "fit.its", "fitImage"], cwd=work, check=True)
        for index, name in enumerate(("Image", "root.dtb", "hvisor.raw")):
            subprocess.run(
                [
                    "dumpimage",
                    "-T",
                    "flat_dt",
                    "-p",
                    str(index),
                    "-o",
                    "payload",
                    "fitImage",
                ],
                cwd=work,
                check=True,
                stdout=subprocess.PIPE,
            )
            if (work / "payload").read_bytes() != (work / name).read_bytes():
                raise ValueError(f"FIT payload mismatch: {name}")
            (work / "payload").unlink()
        dtb_digest = hashlib.sha256(dtb.read_bytes()).hexdigest()
        if "zone1_start" in tests.get("cases", []):
            reservation = "/reserved-memory/nonroot@40000000"
            cells = subprocess.check_output(
                ["fdtget", "-tx", dtb, reservation, "reg"], text=True
            )
            if cells.split() != ["0", "40000000", "0", "40000000"]:
                raise ValueError("Zone 1 RAM is not reserved")
            subprocess.run(["fdtget", dtb, reservation, "no-map"], check=True)
            bundle_sha = pack_zone1(workspace, tests, work, marker)
        else:
            bundle_sha = None
        image = (work / "fitImage").read_bytes()
        (work / "fitImage").replace(staging / "fitImage")

    meta = {
        "commit": commit,
        "build": os.environ.get("BUILD_TAG", ""),
        "marker": marker,
        "hvisor_sha256": digest,
        "kernel_sha256": pins["kernel_sha256"],
        "source_dtb_sha256": pins["dtb_sha256"],
        "disabled_nodes": pins["disable_nodes"],
        "dtb_sha256": dtb_digest,
        "hv_end": hex(hv_end),
        "fit_sha256": hashlib.sha256(image).hexdigest(),
        "zone1_bundle_sha256": bundle_sha,
        "size": len(image),
        "crc32": f"{zlib.crc32(image):08x}",
    }
    manifest.parent.mkdir(exist_ok=True)
    manifest.write_text(json.dumps(meta, indent=2) + "\n")
    print(f"[rk3588] {json.dumps(meta)}", flush=True)
    return meta


@contextmanager
def publish_fit(cfg: dict[str, Any]) -> Iterator[None]:
    """Publish exactly one cell's verified FIT while holding the board lease."""
    workspace = Path(cfg["workspace"])
    meta = json.loads((workspace / "logs/rk3588-fit.json").read_text())
    image = (workspace / ".tftp-staging/fitImage").read_bytes()
    if (
        not image
        or len(image) != meta["size"]
        or not re.fullmatch(r"[0-9a-f]{64}", meta["hvisor_sha256"])
        or not re.fullmatch(
            r"hv-[0-9a-f]{12}-[0-9a-f]{12}-[0-9a-f]{12}", meta["marker"]
        )
        or hashlib.sha256(image).hexdigest() != meta["fit_sha256"]
        or f"{zlib.crc32(image):08x}" != meta["crc32"]
        or meta["build"] != os.environ.get("BUILD_TAG", "")
    ):
        raise ValueError("staged FIT does not match this build")
    directory = Path(cfg["tftp_dir"])
    directory.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=directory, prefix="run-") as tmp:
        path = Path(tmp) / "fitImage"
        path.write_bytes(image)
        path.chmod(0o644)
        if "zone1_start" in cfg["cases"]:
            bundle = (workspace / ".tftp-staging/zone1.tgz").read_bytes()
            if not bundle or hashlib.sha256(bundle).hexdigest() != meta.get(
                "zone1_bundle_sha256"
            ):
                raise ValueError("staged Zone 1 bundle does not match this build")
            guest = path.with_name("zone1.tgz")
            guest.write_bytes(bundle)
            guest.chmod(0o644)
            cfg["zone1_path"] = str(guest.relative_to(directory.parent))
        path.parent.chmod(0o755)
        cfg["fit_path"] = str(path.relative_to(directory.parent))
        cfg["fit_meta"] = meta
        print(
            f"[board] TFTP {cfg['fit_path']} SHA-256 {meta['fit_sha256']}", flush=True
        )
        yield


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bid", required=True)
    parser.add_argument("--commit", required=True)
    args = parser.parse_args()
    entry = get_bid_entry(load_ci(), args.bid)
    tests = entry["tests"]
    if entry["platform_board"] != "rk3588" or tests.get("boot_source") != "tftp_fit":
        parser.error("expected the RK3588 TFTP FIT job")

    # Use the same LLVM tools as make. hvisor.bin already has a uImage header.
    elf = Path("target/aarch64-unknown-none-softfloat/release/hvisor")
    sysroot = subprocess.check_output(
        ["rustc", "--print", "sysroot"], text=True
    ).strip()
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    triple = next(
        line.split()[1] for line in host.splitlines() if line.startswith("host:")
    )
    tools = Path(sysroot) / "lib/rustlib" / triple / "bin"
    nm = subprocess.check_output([tools / "llvm-nm", elf], text=True)
    symbols = {
        cols[2]: int(cols[0], 16)
        for line in nm.splitlines()
        if len(cols := line.split()) == 3
        and cols[2] in {"skernel", "arch_entry", "__hv_end"}
    }
    if symbols["skernel"] != 0x500000 or symbols["arch_entry"] != 0x500000:
        raise ValueError("hvisor load/entry mismatch with RK3588 FIT")
    raw = subprocess.check_output(
        [tools / "llvm-objcopy", elf, "--strip-all", "-O", "binary", "-"]
    )
    pack_fit(Path.cwd(), tests, raw, symbols["__hv_end"], args.commit)


if __name__ == "__main__":
    main()
