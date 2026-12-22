#!/usr/bin/env python3
"""Render SVG figures for the 64 MiB HNSW storage acceleration benchmark."""

from __future__ import annotations

import argparse
import html
import json
from pathlib import Path

MODE_META = {
    "b1_lru": ("B1: LRU", "#6b7280"),
    "b2_lru_ext": ("B2: LRU+Ext", "#2563eb"),
    "b3_2q_ext": ("B3: 2Q+Ext", "#d97706"),
    "b4_slru_fadv_ext": ("B4: SLRU+fadv+Ext", "#059669"),
}
MODE_ORDER = ("b1_lru", "b2_lru_ext", "b3_2q_ext", "b4_slru_fadv_ext")


def _esc(text: str) -> str:
    return html.escape(text, quote=True)


def render_ablation_svg(data: dict[str, object], out_path: Path) -> None:
    summary = data["summary"]["ablation"]
    by_mode = {row["mode"]: row for row in summary}
    modes = [m for m in MODE_ORDER if m in by_mode]
    if not modes:
        raise ValueError("no ablation summary rows found")

    width, height = 940, 430
    top, bottom = 84, 88
    plot_h = height - top - bottom
    p1_left, p1_w = 78, 368
    p2_left, p2_w = 538, 368

    max_reads = max(float(by_mode[m]["ctrl_read_submissions"]["median"]) for m in modes) * 1.22
    if max_reads <= 0:
        max_reads = 1.0
    max_p50 = max(float(by_mode[m]["p50_us"]["median"]) / 1000.0 for m in modes) * 1.22
    if max_p50 <= 0:
        max_p50 = 1.0

    env = data.get("metadata", {}).get("environment", "unknown")
    b1_row = by_mode.get("b1_lru", by_mode[modes[0]])
    b1_budget = b1_row["total_software_budget_bytes"]["median"]
    b1_reads = float(b1_row["ctrl_read_submissions"]["median"])
    b1_p50 = float(b1_row["p50_us"]["median"]) / 1000.0
    base_blocks = by_mode[modes[0]]["base_blocks"]

    short_labels = {
        "b1_lru": "B1: LRU",
        "b2_lru_ext": "B2: +Extent",
        "b3_2q_ext": "B3: 2Q+Ext",
        "b4_slru_fadv_ext": "B4: SLRU+fadv",
    }

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">',
        '<rect width="100%" height="100%" fill="#ffffff"/>',
        f'<text x="{width/2:.1f}" y="27" text-anchor="middle" font-family="sans-serif" font-size="16" font-weight="bold" fill="#111827">64 MiB On-Disk HNSW Storage Ablation (base={base_blocks} blocks, {_esc(str(env))})</text>',
        f'<text x="{width/2:.1f}" y="47" text-anchor="middle" font-family="sans-serif" font-size="12" fill="#4b5563">Equal-byte software budget &lt;= {int(b1_budget):,} B | 12 queries, Recall@5 = {by_mode[modes[0]]["recall"]:.4f} (58/60)</text>',
        f'<text x="{p1_left + p1_w/2:.1f}" y="70" text-anchor="middle" font-family="sans-serif" font-size="12.5" font-weight="bold" fill="#1f2937">(a) Physical Controller Read Submissions</text>',
        f'<text x="{p2_left + p2_w/2:.1f}" y="70" text-anchor="middle" font-family="sans-serif" font-size="12.5" font-weight="bold" fill="#1f2937">(b) End-to-End Single-Query p50 Latency (ms)</text>',
    ]

    # Left panel: Controller read submissions
    for i in range(5):
        frac = i / 4
        y = top + plot_h * (1 - frac)
        val = int(round(max_reads * frac))
        parts.append(f'<line x1="{p1_left}" y1="{y:.1f}" x2="{p1_left+p1_w}" y2="{y:.1f}" stroke="#e5e7eb" stroke-width="1"/>')
        parts.append(f'<text x="{p1_left-8}" y="{y+4:.1f}" text-anchor="end" font-family="sans-serif" font-size="10.5" fill="#4b5563">{val:,}</text>')
    parts.append(f'<line x1="{p1_left}" y1="{top}" x2="{p1_left}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')
    parts.append(f'<line x1="{p1_left}" y1="{top+plot_h}" x2="{p1_left+p1_w}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')
    parts.append(f'<text x="18" y="{top + plot_h/2:.1f}" transform="rotate(-90 18 {top + plot_h/2:.1f})" text-anchor="middle" font-family="sans-serif" font-size="11.5" fill="#374151">Read submissions (median)</text>')

    slot1 = p1_w / len(modes)
    bar1 = min(58.0, slot1 * 0.62)
    for idx, m in enumerate(modes):
        row = by_mode[m]
        _, color = MODE_META[m]
        med = float(row["ctrl_read_submissions"]["median"])
        bar_h = (med / max_reads) * plot_h
        x = p1_left + idx * slot1 + (slot1 - bar1) / 2
        y = top + plot_h - bar_h
        budget = int(row["total_software_budget_bytes"]["median"])
        parts.append(f'<rect x="{x:.1f}" y="{y:.1f}" width="{bar1:.1f}" height="{bar_h:.1f}" rx="4" fill="{color}"/>')
        parts.append(f'<text x="{x+bar1/2:.1f}" y="{y-16:.1f}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="bold" fill="#111827">{int(round(med)):,}</text>')
        if m != "b1_lru" and b1_reads > 0:
            pct = 100.0 * (med - b1_reads) / b1_reads
            parts.append(f'<text x="{x+bar1/2:.1f}" y="{y-4:.1f}" text-anchor="middle" font-family="sans-serif" font-size="9.5" fill="{color}">{pct:+.1f}%</text>')
        parts.append(f'<text x="{x+bar1/2:.1f}" y="{top+plot_h+17}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="bold" fill="#111827">{_esc(short_labels.get(m, m))}</text>')
        parts.append(f'<text x="{x+bar1/2:.1f}" y="{top+plot_h+32}" text-anchor="middle" font-family="sans-serif" font-size="9.5" fill="#4b5563">{row["bcache_blocks"]} blk</text>')
        parts.append(f'<text x="{x+bar1/2:.1f}" y="{top+plot_h+45}" text-anchor="middle" font-family="sans-serif" font-size="9" fill="#6b7280">{budget:,} B</text>')

    # Right panel: Query p50 latency (ms)
    for i in range(5):
        frac = i / 4
        y = top + plot_h * (1 - frac)
        val = max_p50 * frac
        parts.append(f'<line x1="{p2_left}" y1="{y:.1f}" x2="{p2_left+p2_w}" y2="{y:.1f}" stroke="#e5e7eb" stroke-width="1"/>')
        parts.append(f'<text x="{p2_left-8}" y="{y+4:.1f}" text-anchor="end" font-family="sans-serif" font-size="10.5" fill="#4b5563">{val:.0f}</text>')
    parts.append(f'<line x1="{p2_left}" y1="{top}" x2="{p2_left}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')
    parts.append(f'<line x1="{p2_left}" y1="{top+plot_h}" x2="{p2_left+p2_w}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')
    parts.append(f'<text x="{p2_left-46}" y="{top + plot_h/2:.1f}" transform="rotate(-90 {p2_left-46} {top + plot_h/2:.1f})" text-anchor="middle" font-family="sans-serif" font-size="11.5" fill="#374151">Query p50 latency (ms)</text>')

    slot2 = p2_w / len(modes)
    bar2 = min(58.0, slot2 * 0.62)
    for idx, m in enumerate(modes):
        row = by_mode[m]
        _, color = MODE_META[m]
        p50_ms = float(row["p50_us"]["median"]) / 1000.0
        wall_s = float(row["wall_ms"]["median"]) / 1000.0
        bar_h = (p50_ms / max_p50) * plot_h
        x = p2_left + idx * slot2 + (slot2 - bar2) / 2
        y = top + plot_h - bar_h
        parts.append(f'<rect x="{x:.1f}" y="{y:.1f}" width="{bar2:.1f}" height="{bar_h:.1f}" rx="4" fill="{color}"/>')
        parts.append(f'<text x="{x+bar2/2:.1f}" y="{y-16:.1f}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="bold" fill="#111827">{p50_ms:.2f}</text>')
        if m != "b1_lru" and p50_ms > 0:
            sp = b1_p50 / p50_ms
            parts.append(f'<text x="{x+bar2/2:.1f}" y="{y-4:.1f}" text-anchor="middle" font-family="sans-serif" font-size="9.5" font-weight="bold" fill="{color}">{sp:.2f}x</text>')
        parts.append(f'<text x="{x+bar2/2:.1f}" y="{top+plot_h+17}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="bold" fill="#111827">{_esc(short_labels.get(m, m))}</text>')
        parts.append(f'<text x="{x+bar2/2:.1f}" y="{top+plot_h+32}" text-anchor="middle" font-family="sans-serif" font-size="9.5" fill="#4b5563">wall {wall_s:.2f}s</text>')
        parts.append(f'<text x="{x+bar2/2:.1f}" y="{top+plot_h+45}" text-anchor="middle" font-family="sans-serif" font-size="9" fill="#6b7280">12 queries</text>')

    parts.append("</svg>\n")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(parts), encoding="utf-8")


def render_curve_svg(data: dict[str, object], out_path: Path) -> None:
    summary = data["summary"]["curve"]
    if not summary:
        return

    caps = sorted({int(row["base_blocks"]) for row in summary})
    by_key = {(int(row["base_blocks"]), row["mode"]): row for row in summary}
    modes = [m for m in MODE_ORDER if any((c, m) in by_key for c in caps)]

    width, height = 760, 420
    left, right, top, bottom = 92, 40, 70, 90
    plot_w = width - left - right
    plot_h = height - top - bottom

    max_val = max(float(row["ctrl_read_submissions"]["median"]) for row in summary) * 1.12
    if max_val <= 0:
        max_val = 1.0

    env = data.get("metadata", {}).get("environment", "unknown")
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">',
        '<rect width="100%" height="100%" fill="#ffffff"/>',
        f'<text x="{width/2:.1f}" y="28" text-anchor="middle" font-family="sans-serif" font-size="16" font-weight="bold" fill="#111827">64 MiB HNSW Capacity Sweep ({_esc(str(env))})</text>',
        f'<text x="{width/2:.1f}" y="48" text-anchor="middle" font-family="sans-serif" font-size="12" fill="#4b5563">Controller read submissions vs. baseline block budget (129 FAT sectors)</text>',
    ]

    for i in range(5):
        frac = i / 4
        y = top + plot_h * (1 - frac)
        val = int(round(max_val * frac))
        parts.append(f'<line x1="{left}" y1="{y:.1f}" x2="{width-right}" y2="{y:.1f}" stroke="#e5e7eb" stroke-width="1"/>')
        parts.append(f'<text x="{left-10}" y="{y+4:.1f}" text-anchor="end" font-family="sans-serif" font-size="11" fill="#4b5563">{val:,}</text>')

    parts.append(f'<line x1="{left}" y1="{top}" x2="{left}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')
    parts.append(f'<line x1="{left}" y1="{top+plot_h}" x2="{width-right}" y2="{top+plot_h}" stroke="#374151" stroke-width="1.2"/>')

    def _x(idx: int) -> float:
        return left + (plot_w * idx / max(1, len(caps) - 1))

    def _y(val: float) -> float:
        return top + plot_h * (1 - val / max_val)

    for idx, cap in enumerate(caps):
        x = _x(idx)
        parts.append(f'<text x="{x:.1f}" y="{top+plot_h+20}" text-anchor="middle" font-family="sans-serif" font-size="11" fill="#374151">{cap}</text>')
    parts.append(f'<text x="{left + plot_w/2:.1f}" y="{top+plot_h+42}" text-anchor="middle" font-family="sans-serif" font-size="12" fill="#374151">Baseline cache blocks (B1)</text>')
    parts.append(f'<text x="22" y="{top + plot_h/2:.1f}" transform="rotate(-90 22 {top + plot_h/2:.1f})" text-anchor="middle" font-family="sans-serif" font-size="12" fill="#374151">Controller read submissions (median)</text>')

    for m in modes:
        label, color = MODE_META[m]
        pts = []
        for idx, cap in enumerate(caps):
            row = by_key.get((cap, m))
            if row is not None:
                pts.append((_x(idx), _y(float(row["ctrl_read_submissions"]["median"]))))
        if len(pts) >= 2:
            d = " ".join(f"{'M' if i == 0 else 'L'}{x:.1f},{y:.1f}" for i, (x, y) in enumerate(pts))
            parts.append(f'<path d="{d}" fill="none" stroke="{color}" stroke-width="2.4"/>')
        for x, y in pts:
            parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="4" fill="{color}"/>')

    legend_x = left
    legend_y = height - 22
    for idx, m in enumerate(modes):
        label, color = MODE_META[m]
        lx = legend_x + idx * 165
        parts.append(f'<rect x="{lx}" y="{legend_y-9}" width="12" height="10" rx="2" fill="{color}"/>')
        parts.append(f'<text x="{lx+17}" y="{legend_y}" font-family="sans-serif" font-size="11" fill="#111827">{_esc(label)}</text>')

    parts.append("</svg>\n")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(parts), encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--results", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, default=Path("docs/figures"))
    parser.add_argument("--prefix", default="hnsw-storage-qemu")
    args = parser.parse_args()

    data = json.loads(args.results.read_text(encoding="utf-8"))
    if data["summary"]["ablation"]:
        render_ablation_svg(data, args.out_dir / f"{args.prefix}-ablation.svg")
    if data["summary"]["curve"]:
        render_curve_svg(data, args.out_dir / f"{args.prefix}-capacity-curve.svg")


if __name__ == "__main__":
    main()
