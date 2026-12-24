#!/usr/bin/env python3
"""Run the 64 MiB on-disk HNSW storage acceleration benchmark or import VF2 serial logs."""

from __future__ import annotations

import argparse
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import tempfile
import uuid

from gen_hnsw_index import compute_expected_traversal

ROOT = Path(__file__).resolve().parents[1]
SECTOR = 512
SECTORS_PER_CLUSTER = 8
CLUSTER = SECTOR * SECTORS_PER_CLUSTER
RESERVED = 32
FAT_SECTORS = 528
TOTAL_SECTORS = 540_672
FIRST_DATA = RESERVED + 2 * FAT_SECTORS
CLUSTERS = (TOTAL_SECTORS - FIRST_DATA) // SECTORS_PER_CLUSTER

MODE_ORDER = ("b1_lru", "b2_lru_ext", "b3_2q_ext", "b4_slru_fadv_ext")
METRICS = (
    "wall_ms",
    "p50_us",
    "p95_us",
    "mean_us",
    "cache_read_requests",
    "cache_read_hits",
    "cache_read_misses",
    "hit_rate_pct",
    "cache_evictions",
    "ctrl_read_submissions",
    "ctrl_read_bytes",
    "cache_total_bytes",
    "fat_extent_bytes",
    "cache_ghost_bytes",
    "total_software_budget_bytes",
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_hnsw_fat32_image(path: Path, hnsw_idx: Path) -> dict[str, object]:
    """Build a 264 MiB FAT32 superfloppy image containing /HNSW.IDX (64 MiB)."""
    hnsw_bytes = hnsw_idx.stat().st_size
    hnsw_clusters = (hnsw_bytes + CLUSTER - 1) // CLUSTER
    if not 0 < hnsw_clusters <= CLUSTERS - 2:
        raise ValueError("hnsw.idx size exceeds FAT32 image capacity")

    boot = bytearray(SECTOR)
    boot[:11] = b"\xeb\x58\x90FOCOS1.0"
    struct.pack_into(
        "<HBHBHHBHHHII",
        boot,
        11,
        SECTOR,
        SECTORS_PER_CLUSTER,
        RESERVED,
        2,
        0,
        0,
        0xF8,
        0,
        63,
        255,
        0,
        TOTAL_SECTORS,
    )
    struct.pack_into("<IHHIHH", boot, 36, FAT_SECTORS, 0, 0, 2, 1, 6)
    struct.pack_into(
        "<BBBI11s8s", boot, 64, 0x80, 0, 0x29, 0x20261208, b"FOCOS_BENCH", b"FAT32   "
    )
    boot[510:] = b"\x55\xaa"

    fsinfo = bytearray(SECTOR)
    struct.pack_into("<I", fsinfo, 0, 0x41615252)
    struct.pack_into(
        "<III",
        fsinfo,
        484,
        0x61417272,
        CLUSTERS - 1 - hnsw_clusters,
        3 + hnsw_clusters,
    )
    struct.pack_into("<I", fsinfo, 508, 0xAA550000)

    fat = bytearray(FAT_SECTORS * SECTOR)
    struct.pack_into("<III", fat, 0, 0x0FFFFFF8, 0x0FFFFFFF, 0x0FFFFFFF)
    last_cluster = hnsw_clusters + 2
    for cluster in range(3, last_cluster):
        struct.pack_into("<I", fat, cluster * 4, cluster + 1)
    struct.pack_into("<I", fat, last_cluster * 4, 0x0FFFFFFF)

    directory = bytearray(CLUSTER)
    dos_date = ((2026 - 1980) << 9) | (12 << 5) | 8
    struct.pack_into(
        "<11sBBB7HI",
        directory,
        0,
        b"HNSW    IDX",
        0x20,
        0x18,
        0,
        0,
        dos_date,
        dos_date,
        0,
        0,
        dos_date,
        3,
        hnsw_bytes,
    )
    struct.pack_into("<11sB", directory, 32, b"FOCOS_BENCH", 0x08)

    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("wb") as image:
        image.truncate(TOTAL_SECTORS * SECTOR)
        for sector in (0, 6):
            image.seek(sector * SECTOR)
            image.write(boot)
            image.write(fsinfo)
        image.seek(RESERVED * SECTOR)
        image.write(fat)
        image.write(fat)
        image.write(directory)
        with hnsw_idx.open("rb") as src:
            for chunk in iter(lambda: src.read(1024 * 1024), b""):
                image.write(chunk)

    fsck = shutil.which("fsck.vfat") or next(
        (p for p in ("/usr/sbin/fsck.vfat", "/sbin/fsck.vfat") if os.access(p, os.X_OK)),
        None,
    )
    if fsck:
        check = subprocess.run([fsck, "-n", os.fspath(path)], capture_output=True, text=True)
        if check.returncode:
            raise ValueError(
                f"fsck.vfat -n failed ({check.returncode}):\n{check.stdout}{check.stderr}"
            )

    return {
        "image_bytes": TOTAL_SECTORS * SECTOR,
        "image_sha256": sha256_file(path),
        "hnsw_bytes": hnsw_bytes,
        "hnsw_sha256": sha256_file(hnsw_idx),
        "hnsw_clusters": hnsw_clusters,
        "hnsw_fat_sectors": last_cluster * 4 // SECTOR + 1,
        "fsck_vfat_verified": bool(fsck),
    }


def parse_serial(serial: str) -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    done = False
    for line in serial.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("HNSWBENCH_RESULT "):
            results.append(json.loads(stripped.removeprefix("HNSWBENCH_RESULT ")))
        elif stripped.strip() == "HNSWBENCH_DONE":
            done = True
        elif "hnswbench failed errno=" in line:
            raise ValueError(line.strip())
    if not done:
        raise ValueError("serial capture ended before HNSWBENCH_DONE")
    if not results:
        raise ValueError("HNSWBENCH_DONE without any HNSWBENCH_RESULT records")
    return results


def load_queries_fixture(queries_rs: Path | None = None) -> tuple[list[list[float]], str | None]:
    path = queries_rs or (ROOT / "user/hnswbench/queries.rs")
    if not path.exists():
        return [], None
    text = path.read_text(encoding="utf-8")
    m_csum = re.search(r"pub const EXPECTED_CHECKSUM:\s*u64\s*=\s*(0x[0-9a-fA-F]+);", text)
    expected_csum = m_csum.group(1).lower() if m_csum else None
    queries: list[list[float]] = []
    for m_vec in re.finditer(r"Query\s*\{\s*vec:\s*\[([^\]]+)\]", text):
        queries.append([float(tok.strip()) for tok in m_vec.group(1).split(",") if tok.strip()])
    return queries, expected_csum


def expected_index_checksum(hnsw_idx: Path | None = None, queries_rs: Path | None = None) -> str | None:
    queries, fixture_csum = load_queries_fixture(queries_rs)
    if hnsw_idx is not None and hnsw_idx.exists() and queries:
        _hits, _fetches, csum = compute_expected_traversal(hnsw_idx, queries)
        computed = f"0x{csum:016x}"
        if fixture_csum is not None and computed != fixture_csum:
            raise ValueError(
                f"hnsw.idx traversal checksum {computed} != queries.rs EXPECTED_CHECKSUM {fixture_csum}"
            )
        return computed
    return fixture_csum


def validate_results(
    rows: list[dict[str, object]], expected_checksum: str | None = None
) -> list[dict[str, object]]:
    if not rows:
        raise ValueError("no HNSW benchmark rows to validate")
    ref_checksum = str(rows[0]["checksum"]).lower()
    if expected_checksum is not None and ref_checksum != expected_checksum.lower():
        raise ValueError(
            f"checksum {ref_checksum} does not match expected full-node traversal checksum {expected_checksum}"
        )
    ref_fetches = rows[0]["node_fetches"]
    budgets: dict[tuple[str, int, int], dict[str, int]] = {}
    normalized: list[dict[str, object]] = []

    for row in rows:
        recall_hits = int(row["recall_hits"])
        recall_total = int(row["recall_total"])
        recall = recall_hits / recall_total if recall_total else 0.0
        if recall < 0.95:
            raise ValueError(
                f"{row['mode']} r={row['round']}: Recall@5={recall:.4f} < 0.95"
            )
        if str(row["checksum"]).lower() != ref_checksum:
            raise ValueError(
                f"{row['mode']} r={row['round']}: checksum mismatch {row['checksum']} != {ref_checksum}"
            )
        if row["node_fetches"] != ref_fetches:
            raise ValueError(
                f"{row['mode']} r={row['round']}: node_fetches mismatch {row['node_fetches']} != {ref_fetches}"
            )
        if row["cache_read_requests"] != row["cache_read_hits"] + row["cache_read_misses"]:
            raise ValueError(f"{row['mode']} r={row['round']}: cache read counter mismatch")
        if row["ctrl_read_submissions"] != row["cache_read_misses"]:
            raise ValueError(f"{row['mode']} r={row['round']}: ctrl_read_submissions != misses")
        if row["ctrl_read_bytes"] != row["ctrl_read_submissions"] * SECTOR:
            raise ValueError(f"{row['mode']} r={row['round']}: ctrl_read_bytes mismatch")
        if row["ctrl_failures"] != 0:
            raise ValueError(f"{row['mode']} r={row['round']}: ctrl_failures != 0")

        key = (str(row["suite"]), int(row["round"]), int(row["base_blocks"]))
        budgets.setdefault(key, {})[str(row["mode"])] = int(row["total_software_budget_bytes"])

        wall_ns = int(row["wall_ns"])
        cache_reqs = int(row["cache_read_requests"])
        normalized.append(
            {
                **row,
                "recall": recall,
                "wall_ms": wall_ns / 1e6,
                "p50_us": int(row["p50_ns"]) / 1e3,
                "p95_us": int(row["p95_ns"]) / 1e3,
                "mean_us": int(row["mean_ns"]) / 1e3,
                "hit_rate_pct": (100.0 * int(row["cache_read_hits"]) / cache_reqs) if cache_reqs else 0.0,
            }
        )

    for (suite, rnd, base_blocks), mode_budgets in budgets.items():
        if base_blocks < 64 or "b1_lru" not in mode_budgets:
            continue
        b1_budget = mode_budgets["b1_lru"]
        for mode_name, budget in mode_budgets.items():
            if mode_name != "b1_lru" and budget > b1_budget:
                raise ValueError(
                    f"budget violation ({suite} r={rnd} base={base_blocks}): "
                    f"{mode_name}={budget} > b1_lru={b1_budget}"
                )
    return normalized


def _dist(values: list[float]) -> dict[str, float]:
    if len(values) == 1:
        low = high = values[0]
    else:
        low, _, high = statistics.quantiles(values, n=4, method="inclusive")
    return {
        "median": float(statistics.median(values)),
        "q25": float(low),
        "q75": float(high),
        "iqr": float(high - low),
    }


def summarize(rows: list[dict[str, object]]) -> dict[str, list[dict[str, object]]]:
    ablation_groups: dict[tuple[int, str], list[dict[str, object]]] = {}
    curve_groups: dict[tuple[int, str], list[dict[str, object]]] = {}
    for row in rows:
        bucket = ablation_groups if row["suite"] == "ablation" else curve_groups
        bucket.setdefault((int(row["base_blocks"]), str(row["mode"])), []).append(row)

    def _agg(groups: dict[tuple[int, str], list[dict[str, object]]]) -> list[dict[str, object]]:
        out = []
        for (base_blocks, mode), samples in sorted(groups.items(), key=lambda kv: (kv[0][0], MODE_ORDER.index(kv[0][1]) if kv[0][1] in MODE_ORDER else 99)):
            entry: dict[str, object] = {
                "base_blocks": base_blocks,
                "mode": mode,
                "bcache_blocks": samples[0]["bcache_blocks"],
                "n_rounds": len(samples),
                "recall": float(samples[0]["recall"]),
            }
            for metric in METRICS:
                entry[metric] = _dist([float(s[metric]) for s in samples])
            out.append(entry)
        return out

    return {"ablation": _agg(ablation_groups), "curve": _agg(curve_groups)}


def write_outputs(out_dir: Path, payload: dict[str, object], rows: list[dict[str, object]]) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "results.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    csv_path = out_dir / "rounds.csv"
    fieldnames = list(rows[0].keys())
    with csv_path.open("w", newline="", encoding="utf-8") as fh:
        writer = csv.DictWriter(fh, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)


def qemu_command(
    qemu: str,
    kernel: Path,
    image: Path,
    suite: str,
    rounds: int,
    b1: int,
    curve_rounds: int,
    schedule: str,
) -> list[str]:
    return [
        qemu,
        "-machine",
        "virt",
        "-bios",
        "default",
        "-m",
        "128M",
        "-smp",
        "1",
        "-nographic",
        "-no-reboot",
        "-drive",
        f"file={str(image).replace(',', ',,')},if=none,format=raw,id=x0,readonly=on",
        "-device",
        "virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0",
        "-append",
        (
            f"focos.bcache={b1} rdinit=/sbin/hnswbench -- --dev=vda --file=hnsw.idx "
            f"--suite={suite} --rounds={rounds} --b1={b1} "
            f"--curve-rounds={curve_rounds} --schedule={schedule}"
        ),
        "-kernel",
        str(kernel),
    ]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qemu", default="qemu-system-riscv64")
    parser.add_argument("--hnsw-idx", type=Path, default=ROOT / "target/vf2/hnsw.idx")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "target/evidence/hnsw-storage-qemu")
    parser.add_argument("--suite", choices=("ablation", "curve", "all"), default="all")
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--b1", type=int, default=512)
    parser.add_argument("--curve-rounds", type=int, default=3)
    parser.add_argument("--schedule", default="64,128,137,256,512")
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--from-serial-log", type=Path, action="append", default=[])
    args = parser.parse_args()

    external = bool(args.from_serial_log)
    raw_rows: list[dict[str, object]] = []
    timebase_hz: int | None = None
    image_meta: dict[str, object] | None = None

    exp_checksum = expected_index_checksum(args.hnsw_idx) if args.hnsw_idx.exists() else None

    if external:
        for log_path in args.from_serial_log:
            text = log_path.read_text(encoding="utf-8", errors="replace")
            raw_rows.extend(parse_serial(text))
            m = re.search(r"FocOS RAM: .*timebase: (\d+) Hz", text)
            if m:
                timebase_hz = int(m.group(1))
        if args.hnsw_idx.exists():
            image_meta = {
                "hnsw_bytes": args.hnsw_idx.stat().st_size,
                "hnsw_sha256": sha256_file(args.hnsw_idx),
                "hnsw_clusters": (args.hnsw_idx.stat().st_size + CLUSTER - 1) // CLUSTER,
                "hnsw_fat_sectors": 129,
            }
    else:
        if not args.hnsw_idx.exists():
            subprocess.run(
                [
                    "python3",
                    str(ROOT / "scripts/gen_hnsw_index.py"),
                    "--out",
                    str(args.hnsw_idx),
                    "--queries",
                    str(ROOT / "user/hnswbench/queries.rs"),
                ],
                check=True,
            )
        subprocess.run(["make", "build"], cwd=ROOT, check=True)
        target = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
        kernel = target / "riscv64gc-unknown-none-elf/release/focos-kernel"
        with tempfile.TemporaryDirectory(prefix="focos-hnsw-") as tmp:
            image = Path(tmp) / "hnsw-bench.img"
            image_meta = build_hnsw_fat32_image(image, args.hnsw_idx)
            cmd = qemu_command(
                args.qemu,
                kernel,
                image,
                args.suite,
                args.rounds,
                args.b1,
                args.curve_rounds,
                args.schedule,
            )
            vm = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=args.timeout)
            serial = vm.stdout.decode("utf-8", errors="replace")
            if vm.returncode:
                raise ValueError(f"QEMU exited {vm.returncode}:\n{serial[-2000:]}")
            m = re.search(r"FocOS RAM: .*timebase: (\d+) Hz", serial)
            if m:
                timebase_hz = int(m.group(1))
            raw_rows = parse_serial(serial)

    if exp_checksum is None:
        exp_checksum = expected_index_checksum(args.hnsw_idx)
    rows = validate_results(raw_rows, expected_checksum=exp_checksum)
    vf2_bin = ROOT / "target/vf2/focos-vf2.bin"
    vf2_elf = ROOT / "target/vf2/focos-vf2.elf"
    payload: dict[str, object] = {
        "metadata": {
            "run_id": str(uuid.uuid4()),
            "generated_at": datetime.now(timezone.utc).isoformat(),
            "environment": "visionfive2" if external else "qemu_riscv64_virt",
            "board_note": (
                "VisionFive2 8 GiB (JH7110 PCB rev 0xb2), OpenSBI VF2_515_v3.6.1, U-Boot 2021.10, Boot HART 1"
                if external
                else "QEMU VirtIO-MMIO 128 MiB single-hart baseline validating cache policies, extent accounting, and recall"
            ),
            "medium_controller": (
                "JH7110 snps,dw-mshc@0x16020000 polled PIO 4-bit SDHC (/dev/mmcblk0p5), INTMASK=0, DMA/IDMAC disabled, driver_buffer_bytes=0"
                if external
                else "VirtIO-MMIO / virtio-blk-device / read-only raw drive"
            ),
            "focos_vf2_bin_sha256": sha256_file(vf2_bin) if (external and vf2_bin.exists()) else None,
            "focos_vf2_elf_sha256": sha256_file(vf2_elf) if (external and vf2_elf.exists()) else None,
            "timebase_hz": timebase_hz,
            "suite": args.suite,
            "rounds": args.rounds,
            "b1": args.b1,
            "curve_rounds": args.curve_rounds,
            "schedule": [int(x) for x in args.schedule.split(",")],
            "image": image_meta,
            "serial_sources": [
                {"name": p.name, "sha256": sha256_file(p)} for p in args.from_serial_log
            ]
            if external
            else [],
        },
        "summary": summarize(rows),
        "rows": rows,
    }
    write_outputs(args.out_dir, payload, rows)
    print(f"Wrote {len(rows)} validated rows to {args.out_dir / 'results.json'}")


if __name__ == "__main__":
    main()
