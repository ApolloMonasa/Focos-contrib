#!/usr/bin/env python3
"""Regenerate publication-grade FAT32 block-cache evaluation SVGs (stdlib only)."""

import argparse
from html import escape
import json
import math
from pathlib import Path

WIDTH = 1200

# Color-blind-safe academic publication palette (Okabe-Ito / systems-conference inspired)
NAVY = "#1f4e79"
NAVY_DARK = "#0f2942"
VERMILION = "#d95f02"
VERMILION_DARK = "#7c2d12"
TEAL = "#007256"
COBALT = "#1d4ed8"
SLATE_DMA = "#64748b"
PURPLE_META = "#7c3aed"
HIT_FILL = "#ccece6"
HIT_STROKE = "#0f766e"
INK = "#111827"
AXIS_INK = "#1f2937"
MUTED = "#4b5563"
GRID = "#e5e7eb"
THRASH_BG = "#fff7ed"
CLIFF_RED = "#b91c1c"

FONT_STACK = (
    "'Helvetica Neue', Arial, 'Liberation Sans', 'DejaVu Sans', "
    "'Noto Sans CJK SC', sans-serif"
)

# Distinct color + line dash + marker shape per workload (print & grayscale safe)
WORKLOADS = {
    "hot_random": ("Hot random", TEAL, "", "circle"),
    "uniform_random": ("Uniform random", COBALT, "6,3", "square"),
    "sequential": ("Sequential", VERMILION, "2.5,2.5", "triangle"),
}
WORKLOAD_SPECS = {
    "hot_random": ("Hot random", TEAL, "", "circle"),
    "hnsw_trace": ("HNSW trace", PURPLE_META, "8,3,2,3", "diamond"),
    "uniform_random": ("Uniform random", COBALT, "6,3", "square"),
    "sequential": ("Sequential", VERMILION, "2.5,2.5", "triangle"),
}
WORKLOAD_ORDER = ("hot_random", "hnsw_trace", "uniform_random", "sequential")


def active_workloads_from(rows):
    present = {row["workload"] for row in rows}
    if present == set(WORKLOADS):
        return dict(WORKLOADS)
    return {name: WORKLOAD_SPECS[name] for name in WORKLOAD_ORDER if name in present}


class Svg:
    def __init__(self, height, title):
        self.items = [
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" '
            f'viewBox="0 0 {WIDTH} {height}" role="img">',
            f"  <title>{escape(title)}</title>",
            "  <defs>",
            '    <pattern id="hatch-hits" width="6" height="6" patternUnits="userSpaceOnUse" '
            'patternTransform="rotate(45)">',
            f'      <rect width="6" height="6" fill="{HIT_FILL}"/>',
            f'      <line x1="0" y1="0" x2="0" y2="6" stroke="{HIT_STROKE}" '
            'stroke-width="1.4" stroke-opacity="0.45"/>',
            "    </pattern>",
            "  </defs>",
            f'  <rect x="0" y="0" width="{WIDTH}" height="{height}" fill="#ffffff"/>',
            f'  <rect x="1" y="1" width="{WIDTH - 2}" height="{height - 2}" rx="4" '
            'fill="none" stroke="#d1d5db" stroke-width="1"/>',
            f'  <g font-family="{FONT_STACK}" font-variant-numeric="tabular-nums">',
        ]

    def text(self, x, y, label, size=11.5, color=INK, anchor="start", bold=False,
             weight=None, rotate=None):
        fw = weight if weight is not None else (700 if bold else 400)
        transform = f' transform="rotate({rotate[0]} {rotate[1]:.2f} {rotate[2]:.2f})"' if rotate else ""
        self.items.append(
            f'    <text x="{x:.2f}" y="{y:.2f}" fill="{color}" font-size="{size}" '
            f'text-anchor="{anchor}" font-weight="{fw}"{transform}>{escape(str(label))}</text>'
        )

    def rect(self, x, y, width, height, fill, radius=0, stroke="", stroke_width=1, opacity=None):
        if width < 0:
            x, width = x + width, -width
        if height < 0:
            y, height = y + height, -height
        s_attr = f' stroke="{stroke}" stroke-width="{stroke_width}"' if stroke else ""
        o_attr = f' fill-opacity="{opacity}"' if opacity is not None else ""
        rx_attr = f' rx="{radius}"' if radius else ""
        self.items.append(
            f'    <rect x="{x:.2f}" y="{y:.2f}" width="{width:.2f}" height="{height:.2f}" '
            f'fill="{fill}"{o_attr}{s_attr}{rx_attr}/>'
        )

    def line(self, x1, y1, x2, y2, color, width=1.0, dash="", css_class=""):
        d_attr = f' stroke-dasharray="{dash}"' if dash else ""
        c_attr = f' class="{css_class}"' if css_class else ""
        self.items.append(
            f'    <line x1="{x1:.2f}" y1="{y1:.2f}" x2="{x2:.2f}" y2="{y2:.2f}" '
            f'stroke="{color}" stroke-width="{width}"{d_attr}{c_attr}/>'
        )

    def marker(self, x, y, shape, color, size=4.0, hollow=False):
        fill = "#ffffff" if hollow else color
        stroke = color if hollow else "#ffffff"
        sw = 1.7 if hollow else 1.1
        if shape == "circle":
            self.items.append(
                f'    <circle cx="{x:.2f}" cy="{y:.2f}" r="{size:.2f}" '
                f'fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>'
            )
        elif shape == "square":
            s = size * 1.75
            self.items.append(
                f'    <rect x="{x - s / 2:.2f}" y="{y - s / 2:.2f}" width="{s:.2f}" height="{s:.2f}" '
                f'fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>'
            )
        elif shape == "triangle":
            h = size * 1.25
            w = size * 1.2
            pts = f"{x:.2f},{y - h:.2f} {x - w:.2f},{y + h * 0.8:.2f} {x + w:.2f},{y + h * 0.8:.2f}"
            self.items.append(
                f'    <polygon points="{pts}" fill="{fill}" stroke="{stroke}" '
                f'stroke-width="{sw}" stroke-linejoin="round"/>'
            )
        elif shape == "diamond":
            d = size * 1.2
            pts = f"{x:.2f},{y - d:.2f} {x + d:.2f},{y:.2f} {x:.2f},{y + d:.2f} {x - d:.2f},{y:.2f}"
            self.items.append(
                f'    <polygon points="{pts}" fill="{fill}" stroke="{stroke}" '
                f'stroke-width="{sw}" stroke-linejoin="round"/>'
            )

    def whisker(self, x, high, low, color=INK, cap=3.8):
        self.line(x, high, x, low, color, 1.35, css_class="iqr-error-bar")
        for y in (high, low):
            self.line(x - cap, y, x + cap, y, color, 1.35, css_class="iqr-error-bar")

    def write(self, path):
        path.write_text("\n".join([*self.items, "  </g>", "</svg>", ""]), encoding="utf-8")


def nice_ticks(limit, divisions=4):
    if limit <= 0:
        limit = 1.0
    raw = limit / divisions
    mag = 10 ** math.floor(math.log10(raw))
    step = next(s * mag for s in (1, 2, 2.5, 5, 10) if s * mag >= raw - 1e-12)
    top_val = divisions * step
    if top_val < limit * 1.04:
        top_val += step
        divisions += 1
    return step, divisions, top_val


def fmt_num(val):
    if val == 0:
        return "0"
    if val < 1:
        return f"{val:,.3g}"
    if abs(val - round(val)) < 1e-6:
        return f"{int(round(val)):,}"
    return f"{val:,.2f}".rstrip("0").rstrip(".")


def draw_frame_and_yaxis(svg, left, right, top, bottom, limit, y_label, divisions=4, pct=False):
    if pct:
        # Leave 16% internal headroom above 100% so 93% bar labels never touch the top border
        step, n_div, scale_max = 25, 4, 116.0
    else:
        step, n_div, scale_max = nice_ticks(limit, divisions)

    def y_fn(value):
        return bottom - (value / scale_max) * (bottom - top)

    for idx in range(n_div + 1):
        val = idx * step
        yy = y_fn(val)
        if 0 < idx and (pct or idx < n_div):
            svg.line(left, yy, right, yy, GRID, 1.0, dash="3,3")
        svg.line(left - 4, yy, left, yy, AXIS_INK, 1.15)
        label = f"{int(val)}%" if pct else fmt_num(val)
        svg.text(left - 7, yy + 3.8, label, size=10.5, color=AXIS_INK, anchor="end")

    # 4-sided scientific plot frame
    svg.rect(left, top, right - left, bottom - top, "none", stroke=AXIS_INK, stroke_width=1.25)
    mid_y = (top + bottom) / 2
    label_x = left - (44 if pct else 54)
    svg.text(label_x, mid_y, y_label, size=11.5, color=INK, anchor="middle",
             weight=600, rotate=(-90, label_x, mid_y))
    return y_fn


def header_band(svg, meta, mode_title, sample_count, schedule):
    image = meta["image"]
    params = meta["workload_params"]
    if meta["environment"] == "qemu_riscv64_virt":
        env_title = "QEMU RISC-V virt (128M, 1 hart, VirtIO-MMIO)"
        env_note = "Reference pipeline paired with VisionFive2 SD protocol"
    else:
        env_title = "VisionFive2 SD (JH7110 8 GiB, DwMshc Polled PIO, mmcblk0p5)"
        env_note = "Physical SDHC hardware measurements"
    commit = (meta.get("git_sha") or "unrecorded")[:10]
    dirty = "*" if meta.get("git_dirty") else ""

    svg.text(28, 28, f"FAT32 Block Cache {mode_title}  —  {env_title}", size=15.5, bold=True)
    svg.text(
        28, 46,
        f"{env_note}  ·  commit {commit}{dirty}  ·  n={sample_count} {schedule} rounds × "
        f"{params['requests']} pread64({params['req_bytes'] / 1024:g} KiB)  ·  "
        f"{image['corpus_bytes'] / 2**20:g} MiB corpus "
        f"({image['corpus_fat_sectors']} FAT + {image['corpus_data_sectors']} data sectors)",
        size=11, color=MUTED,
    )
    svg.line(24, 56, WIDTH - 24, 56, "#e5e7eb", 1.0)


def format_cache_mode(label, blocks):
    if blocks == 0:
        return f"{label}: 0 blocks (bypass)"
    return f"{label}: {blocks} blocks ({blocks / 2:g} KiB write-through LRU)"


def comparison(data, path):
    summary = {(row["workload"], row["config_label"]): row for row in data["summary"]}
    values = list(summary.values())
    active = active_workloads_from(values)
    is_legacy3 = list(active) == list(WORKLOADS)
    meta = data["protocol_metadata"]
    svg = Svg(472, "FAT32 block cache · paired comparison")
    header_band(svg, meta, "Paired AB/BA Evaluation", values[0]["n_rounds"], "interleaved")

    first_w = next(iter(active))
    b0_blk, b1_blk = (summary[(first_w, lbl)]["bcache_blocks"] for lbl in ("B0", "B1"))

    # Unified top scientific legend strip (y=75)
    b0_text = format_cache_mode("B0", b0_blk)
    b1_text = format_cache_mode("B1", b1_blk)
    b1_x = max(202, 46 + round(len(b0_text) * 5.8) + 22)
    hit_x = max(488, b1_x + 18 + round(len(b1_text) * 5.8) + 22)
    shift = hit_x - 488
    tail_x = 676 + shift
    iqr_x = 862 + shift

    ly = 76
    svg.rect(28, ly - 9, 13, 10, NAVY, radius=1.5, stroke=NAVY_DARK, stroke_width=1)
    svg.text(46, ly, b0_text, size=11, color=INK, weight=500)

    svg.rect(b1_x, ly - 9, 13, 10, VERMILION, radius=1.5, stroke=VERMILION_DARK, stroke_width=1)
    svg.text(b1_x + 18, ly, b1_text, size=11, color=INK, weight=500)

    svg.rect(hit_x, ly - 9, 13, 10, "url(#hatch-hits)", radius=1.5, stroke=HIT_STROKE, stroke_width=1)
    svg.text(hit_x + 18, ly, "Avoided I/O (cache hits)", size=11, color=INK, weight=500)

    svg.marker(tail_x, ly - 4, "diamond", VERMILION, size=3.8, hollow=True)
    svg.text(tail_x + 11, ly, "Tail latency (median p95)", size=11, color=INK, weight=500)

    svg.line(iqr_x, ly - 9, iqr_x, ly + 1, INK, 1.35)
    svg.line(iqr_x - 4, ly - 9, iqr_x + 4, ly - 9, INK, 1.35)
    svg.line(iqr_x - 4, ly + 1, iqr_x + 4, ly + 1, INK, 1.35)
    svg.text(iqr_x + 11, ly, "Q25–Q75 (IQR)", size=11, color=INK, weight=500)

    top, bottom = 122, 376

    # Panel (a): Per-request latency
    p1_l, p1_r = 86, 386
    svg.text(p1_l, 106, "(a) Per-request latency", size=13, bold=True)
    lat_max = max(max(row["p95_us"]["q75"], row["p50_us"]["q75"]) for row in values) * 1.12
    lat_y = draw_frame_and_yaxis(svg, p1_l, p1_r, top, bottom, lat_max, "Latency (µs / pread64)")

    # Panel (b): Host-to-controller read submissions
    p2_l, p2_r = 484, 784
    svg.text(p2_l, 106, "(b) Host-to-controller read submissions", size=13, bold=True)
    reads_max = max(
        row["ctrl_read_submissions"]["q75"] + row["cache_read_hits"]["median"]
        for row in values
    ) * 1.12
    reads_y = draw_frame_and_yaxis(
        svg, p2_l, p2_r, top, bottom, reads_max, "Submissions (512 B block requests)"
    )

    # Panel (c1): Cache hit rate (%) [top subplot] & (c2): Software buffer budget (KiB) [bottom]
    p3_l, p3_r = 872, 1172
    c1_top, c1_bot = 122, 248
    svg.text(p3_l, 106, "(c) Cache hit rate & software buffer budget", size=13, bold=True)
    hit_y = draw_frame_and_yaxis(svg, p3_l, p3_r, c1_top, c1_bot, 100.0, "Hit rate (%)", pct=True)

    if is_legacy3:
        bar_w = 22
        dx_pair = 14
        short_names = {
            "hot_random": "Hot random",
            "uniform_random": "Uniform random",
            "sequential": "Sequential",
        }
        group_centers = [54 + idx * 96 for idx in range(len(active))]
        x_label_size = 11
    else:
        bar_w = 18
        dx_pair = 11
        short_names = {
            "hot_random": "Hot rand.",
            "hnsw_trace": "HNSW trace",
            "uniform_random": "Uniform",
            "sequential": "Sequential",
        }
        n_w = len(active)
        span = 300.0 / n_w
        group_centers = [span * (idx + 0.5) for idx in range(n_w)]
        x_label_size = 9.8

    for idx, workload in enumerate(active):
        w_name = short_names[workload]
        offset_x = group_centers[idx]
        # Centers in panel (a), (b), (c1)
        c1 = p1_l + offset_x
        c2 = p2_l + offset_x
        c3 = p3_l + offset_x

        for px_c, bot in ((c1, bottom), (c2, bottom), (c3, c1_bot)):
            svg.line(px_c, bot, px_c, bot + 4, AXIS_INK, 1.15)
        svg.text(c1, bottom + 19, w_name, size=x_label_size, anchor="middle", color=INK, weight=500)
        svg.text(c2, bottom + 19, w_name, size=x_label_size, anchor="middle", color=INK, weight=500)
        svg.text(c3, c1_bot + 17, w_name, size=min(x_label_size, 10.5), anchor="middle", color=INK, weight=500)

        r_b0 = summary[workload, "B0"]
        r_b1 = summary[workload, "B1"]

        for label, fill, stroke, dx in (
            ("B0", NAVY, NAVY_DARK, -dx_pair),
            ("B1", VERMILION, VERMILION_DARK, dx_pair),
        ):
            row = summary[workload, label]
            # (a) Latency bar + IQR whisker + stemmed p95 diamond
            x1 = c1 + dx
            p50 = row["p50_us"]
            p95_med = row["p95_us"]["median"]
            y50 = lat_y(p50["median"])
            y95 = lat_y(p95_med)
            svg.rect(x1 - bar_w / 2, y50, bar_w, bottom - y50, fill, stroke=stroke, stroke_width=1.0)
            svg.whisker(x1, lat_y(p50["q75"]), lat_y(p50["q25"]), INK, cap=3.5)
            if y95 < y50 - 2:
                svg.line(x1, y50, x1, y95 + 4, stroke, 1.1, dash="2,2")
            dia_y = min(y95, y50 - 4.5) if abs(y95 - y50) < 4.5 else y95
            svg.marker(x1, dia_y, "diamond", fill, size=3.7, hollow=True)

            # (b) Controller submissions + hatched avoided hits
            x2 = c2 + dx
            reads = row["ctrl_read_submissions"]
            hits = row["cache_read_hits"]["median"]
            yr = reads_y(reads["median"])
            if hits > 0:
                yt = reads_y(reads["median"] + hits)
                svg.rect(x2 - bar_w / 2, yt, bar_w, yr - yt, "url(#hatch-hits)",
                         stroke=HIT_STROKE, stroke_width=0.9)
            svg.rect(x2 - bar_w / 2, yr, bar_w, bottom - yr, fill, stroke=stroke, stroke_width=1.0)
            svg.whisker(x2, reads_y(reads["q75"]), reads_y(reads["q25"]), INK, cap=3.5)

            # (c1) Hit rate (%)
            x3 = c3 + dx
            hr = row["hit_rate_pct"]["median"]
            yh = hit_y(hr)
            if bottom_h := (c1_bot - yh):
                svg.rect(x3 - bar_w / 2, yh, bar_w, bottom_h, fill, stroke=stroke, stroke_width=1.0)
            lbl_y = min(yh - 5, c1_bot - 5)
            svg.text(x3, lbl_y, f"{hr:.0f}%", size=9.8, anchor="middle",
                     color=stroke if label == "B1" else MUTED, weight=700 if label == "B1" else 400)

        # Direct speedup & I/O reduction annotations on B1 (placed in clean open headroom)
        b0_p50 = r_b0["p50_us"]["median"]
        b1_p50 = r_b1["p50_us"]["median"]
        if b1_p50 > 0 and b0_p50 / b1_p50 >= 1.05:
            ratio = b0_p50 / b1_p50
            b1_top = min(lat_y(b1_p50) - 4.5, lat_y(r_b1["p95_us"]["median"])) - 10
            lbl = f"{ratio:.2f}×" if ratio < 10 else f"{ratio:.1f}×"
            svg.rect(c1 + dx_pair - 16, b1_top - 10, 32, 12.5, "#ffffff", radius=2, opacity=0.88)
            svg.text(c1 + dx_pair, b1_top, lbl, size=9.8, color=VERMILION_DARK, anchor="middle", bold=True)

        b0_io = r_b0["ctrl_read_submissions"]["median"]
        b1_io = r_b1["ctrl_read_submissions"]["median"]
        b1_hits = r_b1["cache_read_hits"]["median"]
        if b0_io > 0 and b1_io < b0_io:
            red = 100.0 * (1.0 - b1_io / b0_io)
            stack_top = reads_y(b1_io + b1_hits) - 7
            svg.text(c2 + dx_pair, stack_top, f"-{red:.1f}%", size=9.8,
                     color=VERMILION_DARK, anchor="middle", bold=True)

    # Panel (c2): Horizontal stacked Software Buffer Budget (KiB) [y=298..376]
    c2_top, c2_bot = 304, 376
    svg.text(p3_l, 291, "Total software buffer budget (KiB)", size=11.5, bold=True, color=INK)
    max_kib = max(row["total_software_budget_bytes"]["median"] / 1024.0 for row in values)
    _, _, kib_scale = nice_ticks(max(max_kib * 1.18, 10.0), divisions=4)

    def x_kib(kib_val):
        return p3_l + (kib_val / kib_scale) * (p3_r - p3_l)

    svg.rect(p3_l, c2_top, p3_r - p3_l, c2_bot - c2_top, "none", stroke=AXIS_INK, stroke_width=1.2)
    for t_idx in range(5):
        kv = t_idx * (kib_scale / 4.0)
        xx = x_kib(kv)
        if 0 < t_idx < 4:
            svg.line(xx, c2_top, xx, c2_bot, GRID, 1.0, dash="3,3")
        svg.line(xx, c2_bot, xx, c2_bot + 4, AXIS_INK, 1.1)
        svg.text(xx, c2_bot + 16, fmt_num(kv), size=10, color=AXIS_INK, anchor="middle")
    svg.text((p3_l + p3_r) / 2, c2_bot + 31, "Memory Footprint (KiB)", size=10.5,
             color=INK, anchor="middle", weight=600)

    segments = (
        ("driver_buffer_bytes", SLATE_DMA, "DMA/bounce"),
        ("cache_metadata_bytes", PURPLE_META, "LRU/hash meta"),
        ("cache_data_budget_bytes", TEAL, "Cache data"),
    )
    for r_idx, cfg in enumerate(("B0", "B1")):
        row = summary[first_w, cfg]
        ry = c2_top + 11 + r_idx * 30
        svg.text(p3_l - 7, ry + 13, cfg, size=11, color=INK, anchor="end", bold=True)
        cur = 0.0
        for key, seg_color, _ in segments:
            seg_kib = row[key]["median"] / 1024.0
            if seg_kib > 0:
                svg.rect(x_kib(cur), ry, x_kib(cur + seg_kib) - x_kib(cur), 18,
                         seg_color, stroke="#ffffff", stroke_width=0.6)
                cur += seg_kib
        tot_kib = row["total_software_budget_bytes"]["median"] / 1024.0
        svg.text(x_kib(cur) + 6, ry + 13, f"{tot_kib:.1f} KiB" if tot_kib % 1 else f"{tot_kib:.0f} KiB",
                 size=10, color=INK, weight=600)

    # Compact segment legend under Panel (c2)
    sx = p3_l - 22
    for idx_s, (_, seg_color, seg_lbl) in enumerate(segments):
        lx = sx + idx_s * 108
        svg.rect(lx, 422, 10, 8, seg_color, radius=1.5)
        svg.text(lx + 14, 429.5, seg_lbl, size=10, color=MUTED)

    svg.text((p1_l + p1_r) / 2, 416, "Workload", size=11, color=INK, anchor="middle", weight=600)
    svg.text((p2_l + p2_r) / 2, 416, "Workload", size=11, color=INK, anchor="middle", weight=600)

    media_excl = (
        "excluding host OS page cache"
        if meta["environment"] == "qemu_riscv64_virt"
        else "excluding SD-card internal SRAM"
    )
    svg.line(24, 441, WIDTH - 24, 441, "#e5e7eb", 1.0)
    svg.text(
        28, 458,
        f"Note: Submissions count host-to-controller block requests ({media_excl}). "
        "Bars & × labels report median (p50); diamonds denote median p95.",
        size=10.5, color=MUTED,
    )
    svg.write(path)


def compute_log_break_positions(capacities, left, right):
    """Map capacities onto a scientific broken-zero + log2 axis with minimum label clearance."""
    if len(capacities) == 1:
        return {capacities[0]: (left + right) / 2}, None

    has_zero = capacities[0] == 0
    positives = [c for c in capacities if c > 0]
    pos = {}
    break_x = None

    if has_zero and positives:
        pos[0] = left + 18.0
        break_x = left + 41.0
        log_left = left + 66.0
    else:
        log_left = left + 18.0
        positives = capacities

    log_right = right - 18.0
    if len(positives) == 1:
        pos[positives[0]] = (log_left + log_right) / 2
        return pos, break_x

    logs = [math.log2(max(c, 0.5)) for c in positives]
    lo, hi = logs[0], logs[-1]
    span = max(hi - lo, 1e-6)
    xs = [log_left + (lv - lo) / span * (log_right - log_left) for lv in logs]

    # Enforce minimum 24px tick separation (e.g., 16 vs 17 blocks) while keeping monotonic order
    min_gap = min(24.0, (log_right - log_left) / max(1, len(xs) - 1))
    for i in range(1, len(xs)):
        if xs[i] - xs[i - 1] < min_gap:
            xs[i] = xs[i - 1] + min_gap
    if xs[-1] > log_right:
        overflow = xs[-1] - log_right
        # Compress proportionally from the right while preserving min_gap
        for i in range(len(xs) - 1, -1, -1):
            target = xs[i] - overflow * (i / max(1, len(xs) - 1))
            if i < len(xs) - 1:
                target = min(target, xs[i + 1] - min_gap)
            xs[i] = max(log_left + i * min_gap * 0.5, target)

    for cap, x_val in zip(positives, xs):
        pos[cap] = x_val
    return pos, break_x


def draw_axis_break(svg, bx, y_axis):
    svg.rect(bx - 4.5, y_axis - 3, 9, 6, "#ffffff")
    svg.line(bx - 5, y_axis + 4, bx - 1, y_axis - 4, AXIS_INK, 1.2)
    svg.line(bx + 1, y_axis + 4, bx + 5, y_axis - 4, AXIS_INK, 1.2)


def detect_fat_pin_transition(indexed, meta):
    capacities = sorted({blocks for _, blocks in indexed})
    image = meta.get("image", {})
    params = meta.get("workload_params", {})
    sector_bytes = image.get("bytes_per_sector", 512)
    fat_sectors = image.get("corpus_fat_sectors")
    req_bytes = params.get("req_bytes")
    if not (fat_sectors and req_bytes and sector_bytes > 0 and req_bytes % sector_bytes == 0):
        return None, None, None, None
    req_sectors = req_bytes // sector_bytes
    expected_pin = fat_sectors + req_sectors
    if expected_pin not in capacities:
        return None, None, None, None
    prev_caps = [c for c in capacities if 0 < c < expected_pin]
    if not prev_caps:
        return None, None, None, None

    def seq_hit_rate(cap):
        row = indexed.get(("sequential", cap))
        return row["hit_rate_pct"]["median"] if row else None

    pin_hr = seq_hit_rate(expected_pin)
    if pin_hr is None or pin_hr <= 0:
        return None, None, None, None
    if any(seq_hit_rate(c) != 0 for c in prev_caps):
        return None, None, None, None
    return prev_caps[-1], expected_pin, fat_sectors, req_sectors


def curve_notes(indexed, meta):
    def get(workload, capacity, key):
        row = indexed.get((workload, capacity))
        return row[key]["median"] if row else None

    def reduction(workload, capacity):
        baseline = get(workload, 0, "ctrl_read_submissions")
        reads = get(workload, capacity, "ctrl_read_submissions")
        return 100 * (1 - reads / baseline) if baseline and reads is not None else None

    notes = []
    params = meta["workload_params"]
    thrash_cap, pin_cap, fat_sectors, req_sectors = detect_fat_pin_transition(indexed, meta)
    if thrash_cap is not None and pin_cap is not None:
        notes.append(
            f"≤{thrash_cap} blocks (≤{thrash_cap / 2:g} KiB): cyclic LRU scan thrashing across "
            f"{fat_sectors} FAT + {req_sectors} data sectors yields 0.0% hits."
        )
        cliff = reduction("sequential", pin_cap)
        base_reads = get("sequential", 0, "ctrl_read_submissions")
        pin_reads = get("sequential", pin_cap, "ctrl_read_submissions")
        if cliff is not None and base_reads is not None and pin_reads is not None:
            notes.append(
                f"{pin_cap} blocks ({pin_cap / 2:g} KiB): pins all {fat_sectors} FAT sectors, "
                f"cutting submissions by {cliff:.1f}% ({fmt_num(base_reads)} to {fmt_num(pin_reads)})."
            )
    hot, hnsw, seq = (
        reduction("hot_random", 512),
        reduction("hnsw_trace", 512),
        reduction("sequential", 512),
    )
    if hot is not None and seq is not None:
        single_pass = (
            params.get("requests", 0) * params.get("req_bytes", 0)
            <= params.get("file_bytes", 0)
        )
        seq_clause = (
            f"single-pass sequential plateaus at -{seq:.1f}%."
            if single_pass
            else f"sequential I/O drops {seq:.1f}%."
        )
        hnsw_clause = f" HNSW-trace I/O drops {hnsw:.1f}%;" if hnsw is not None else ""
        notes.append(f"512 blocks (256 KiB): hot-random I/O drops {hot:.1f}%;{hnsw_clause} {seq_clause}")
    elif hnsw is not None:
        notes.append(f"512 blocks (256 KiB): HNSW-trace I/O drops {hnsw:.1f}%.")
    return notes


def capacity_curve(data, path):
    rows = data["capacity_curve_summary"]
    active = active_workloads_from(rows)
    is_legacy3 = list(active) == list(WORKLOADS)
    indexed = {(row["workload"], row["bcache_blocks"]): row for row in rows}
    capacities = sorted({blocks for _, blocks in indexed})
    meta = data["protocol_metadata"]
    thrash_cap, pin_cap, _, _ = detect_fat_pin_transition(indexed, meta)
    svg = Svg(492, "FAT32 block cache · capacity curve")
    header_band(svg, meta, "Capacity Ablation & Phase-Transition Curve", rows[0]["n_rounds"], "rotated")

    # Unified top scientific legend strip (y=76)
    ly = 76
    step_x = 176 if is_legacy3 else 132
    for idx, (name, color, dash, shape) in enumerate(active.values()):
        lx = 28 + idx * step_x
        svg.line(lx, ly - 4, lx + 26, ly - 4, color, 2.2, dash=dash)
        svg.marker(lx + 13, ly - 4, shape, color, size=3.8)
        svg.text(lx + 33, ly, name, size=11 if is_legacy3 else 10.5, color=INK, weight=500)

    svg.line(575, ly - 9, 575, ly + 1, INK, 1.35)
    svg.line(571, ly - 9, 579, ly - 9, INK, 1.35)
    svg.line(571, ly + 1, 579, ly + 1, INK, 1.35)
    svg.text(586, ly, "Points: median  |  Whiskers: Q25–Q75 (IQR)", size=11, color=INK, weight=500)

    if thrash_cap is not None and pin_cap is not None:
        thrash_label = f"LRU thrashing (≤{thrash_cap} blk)"
        svg.rect(868, ly - 9, 13, 10, THRASH_BG, stroke="#fdba74", stroke_width=1)
        svg.text(886, ly, thrash_label, size=11, color=INK, weight=500)
        pin_lx = max(1036, 886 + len(thrash_label) * 6 + 12)
        svg.line(pin_lx, ly - 4, pin_lx + 18, ly - 4, CLIFF_RED, 1.5, dash="4,3")
        svg.text(pin_lx + 24, ly, f"{pin_cap}-blk FAT pin", size=11, color=CLIFF_RED, weight=600)

    top, bottom = 122, 356
    panels = [
        (92, 568, "(a) Host-to-controller read submissions",
         "Submissions (512 B block requests)", "ctrl_read_submissions"),
        (686, 1162, "(b) Round wall time",
         "Round wall time (ms per round)", "wall_ms"),
    ]

    for left, right, p_title, y_label, metric in panels:
        svg.text(left, 106, p_title, size=13, bold=True)
        positions, break_x = compute_log_break_positions(capacities, left, right)

        # Highlight cyclic thrashing regime before drawing grid/frame
        if thrash_cap is not None and thrash_cap in positions:
            svg.rect(left, top, positions[thrash_cap] - left + 4, bottom - top, THRASH_BG, opacity=0.8)

        max_val = max(row[metric]["q75"] for row in rows) * 1.12
        y_fn = draw_frame_and_yaxis(svg, left, right, top, bottom, max_val, y_label)

        # Vertical gridlines & threshold marker
        for blk in capacities:
            px = positions[blk]
            is_cliff = pin_cap is not None and blk == pin_cap
            t_col = CLIFF_RED if is_cliff else AXIS_INK
            svg.line(px, bottom, px, bottom + (5.5 if is_cliff else 4), t_col, 1.35 if is_cliff else 1.1)
            if blk != 0 and not is_cliff:
                svg.line(px, top, px, bottom, GRID, 0.8, dash="2,3")

        if pin_cap is not None and pin_cap in positions:
            cx_pin = positions[pin_cap]
            svg.line(cx_pin, top, cx_pin, bottom, CLIFF_RED, 1.35, dash="4,3")
            tag_label = f"{pin_cap} blk ({pin_cap / 2:g} KiB) threshold"
            tag_w = max(140, round(len(tag_label) * 5.2 + 4))
            tag_x = min(cx_pin + 6, right - tag_w - 8)
            svg.rect(tag_x, top + 7, tag_w, 19, "#ffffff", radius=3, stroke="#fca5a5", stroke_width=0.9)
            svg.text(tag_x + tag_w / 2, top + 20, tag_label,
                     size=9.8, color=CLIFF_RED, anchor="middle", bold=True)

        if break_x is not None:
            draw_axis_break(svg, break_x, bottom)
            draw_axis_break(svg, break_x, top)

        # X-axis two-row labels (blocks / KiB)
        svg.text(left - 7, bottom + 18, "blocks", size=10, color=MUTED, anchor="end", weight=600)
        svg.text(left - 7, bottom + 33, "KiB", size=10, color=MUTED, anchor="end", weight=600)
        for idx_c, blk in enumerate(capacities):
            px = positions[blk]
            dy = 26 * (idx_c % 2) if len(capacities) > 10 else 0
            is_cliff = pin_cap is not None and blk == pin_cap
            lbl_color = CLIFF_RED if is_cliff else INK
            sub_color = CLIFF_RED if is_cliff else MUTED
            fw = 700 if is_cliff else 500
            left_adj = blk > 0 and (blk - 1) in positions
            right_adj = (blk + 1) in positions
            anc = "end" if (right_adj and not left_adj) else (
                "start" if (left_adj and not right_adj) else "middle"
            )
            tx = px - 1 if anc == "end" else px
            svg.text(tx, bottom + 18 + dy, blk, size=10, color=lbl_color, anchor=anc, weight=fw)
            svg.text(tx, bottom + 33 + dy, f"{blk / 2:g}", size=9.8, color=sub_color, anchor=anc, weight=fw)

        svg.text(
            (left + right) / 2, bottom + 54,
            "Block Cache Capacity (512 B blocks / KiB, broken-zero log₂ scale)",
            size=11, color=INK, anchor="middle", weight=600,
        )

        # Draw curves (lines first, then whiskers & distinct geometric markers on top)
        for workload, (_, color, dash, _) in active.items():
            prev = None
            for blk in capacities:
                px = positions[blk]
                py = y_fn(indexed[workload, blk][metric]["median"])
                if prev is not None:
                    # Break line slightly across zero-break for clean visual honesty
                    svg.line(prev[0], prev[1], px, py, color, 2.15, dash=dash)
                prev = (px, py)

        for idx_w, (workload, (_, color, _, shape)) in enumerate(active.items()):
            for blk in capacities:
                stat = indexed[workload, blk][metric]
                px = positions[blk]
                py = y_fn(stat["median"])
                svg.whisker(px, y_fn(stat["q75"]), y_fn(stat["q25"]), color, cap=3.2)
                svg.marker(px, py, shape, color, size=3.9)

    media_scope = (
        "(Host-to-controller counters exclude host OS page cache.)"
        if meta["environment"] == "qemu_riscv64_virt"
        else "(Host-to-controller counters exclude SD-card internal SRAM.)"
    )
    svg.line(24, 428, WIDTH - 24, 428, "#e5e7eb", 1.0)
    notes = curve_notes(indexed, meta)
    if notes:
        svg.text(28, 446, "  ·  ".join(notes[:2]), size=10.3, color=INK, weight=500)
        if len(notes) > 2:
            svg.text(28, 463, notes[2] + f"  {media_scope}", size=10.3, color=MUTED)
        else:
            svg.text(28, 463, "Counters measure host controller submissions, not media-internal I/O.",
                     size=10.3, color=MUTED)
    else:
        svg.text(28, 452, "Counters measure host controller submissions, not media-internal I/O.",
                 size=10.5, color=MUTED)
    svg.write(path)


def plot(data, out_dir, prefix=None):
    out_dir.mkdir(parents=True, exist_ok=True)
    environment = data["protocol_metadata"]["environment"]
    has_hnsw = any(row["workload"] == "hnsw_trace" for row in data.get("summary", ()))
    if prefix is None:
        base = "fat32-hnsw-trace" if has_hnsw else "fat32-cache"
        prefix = f"{base}-qemu" if environment == "qemu_riscv64_virt" else f"{base}-visionfive2"
    comparison(data, out_dir / f"{prefix}-comparison.svg")
    if data["capacity_curve_summary"]:
        capacity_curve(data, out_dir / f"{prefix}-capacity-curve.svg")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--prefix", help="output SVG filename prefix")
    args = parser.parse_args()
    plot(json.loads(args.input.read_text(encoding="utf-8")), args.out_dir, args.prefix)


if __name__ == "__main__":
    main()
