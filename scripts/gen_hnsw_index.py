#!/usr/bin/env python3
"""Generate a deterministic 64 MiB 3-tier on-disk HNSW index and Rust query fixtures.

Layout (4,096 B per node, N = 16,384 nodes => 67,108,864 B / 64 MiB):
  offset    0..4   : u32 magic = 0x484E5357 ("HNSW")
  offset    4..5   : u8  level (2 = L2 super-hub, 1 = L1 topic hub, 0 = L0 leaf)
  offset    5..6   : u8  degree (valid neighbors in neighbors[])
  offset    6..8   : u16 reserved = 0
  offset    8..12  : u32 node_id
  offset   12..16  : u32 topic
  offset   16..272 : f32[64] L2-normalized embedding
  offset  272..400 : u32[32] neighbor node IDs (0xFFFFFFFF for unused)
  offset  400..4096: deterministic non-zero payload bytes
"""

from __future__ import annotations

import argparse
import json
import struct
from pathlib import Path

try:
    import numpy as np
except ImportError:  # pragma: no cover - optional fallback
    np = None

MAGIC = 0x484E_5357
NUM_NODES = 16_384
DIM = 64
MAX_DEGREE = 32
NODE_BYTES = 4_096
SUPER_HUB_COUNT = 8
NUM_TOPICS = 64
TOPICS_PER_SUPER = NUM_TOPICS // SUPER_HUB_COUNT
HUB_COUNT = SUPER_HUB_COUNT + NUM_TOPICS  # 72 (0..8 L2, 8..72 L1)
ENTRY_NODE = 0
TOP_K = 5
EF_SEARCH = 9
QUERY_TOPICS = [0, 16, 40, 2, 18, 42, 5, 21, 45, 7, 23, 47]
NUM_QUERIES = len(QUERY_TOPICS)
SEED = 0x202612080009CAFE
UNUSED_NEIGHBOR = 0xFFFF_FFFF

PAYLOAD_LEN = NODE_BYTES - (16 + DIM * 4 + MAX_DEGREE * 4)


def _generate_numpy(out_path: Path) -> tuple[list[list[float]], list[list[int]], int]:
    rng = np.random.default_rng(SEED)

    super_centers = rng.standard_normal((SUPER_HUB_COUNT, DIM), dtype=np.float32)
    super_centers /= np.linalg.norm(super_centers, axis=1, keepdims=True)

    topic_centers = np.empty((NUM_TOPICS, DIM), dtype=np.float32)
    for g in range(SUPER_HUB_COUNT):
        c = super_centers[g] + rng.standard_normal((TOPICS_PER_SUPER, DIM), dtype=np.float32) * np.float32(0.20)
        c /= np.linalg.norm(c, axis=1, keepdims=True)
        topic_centers[g * TOPICS_PER_SUPER : (g + 1) * TOPICS_PER_SUPER] = c

    vecs = np.empty((NUM_NODES, DIM), dtype=np.float32)
    topics = np.empty(NUM_NODES, dtype=np.uint32)
    levels = np.zeros(NUM_NODES, dtype=np.uint8)
    neighbors = np.full((NUM_NODES, MAX_DEGREE), UNUSED_NEIGHBOR, dtype=np.uint32)

    # Nodes 0..8: L2 super-hubs.
    vecs[:SUPER_HUB_COUNT] = super_centers
    topics[:SUPER_HUB_COUNT] = np.arange(SUPER_HUB_COUNT, dtype=np.uint32)
    levels[:SUPER_HUB_COUNT] = 2

    # Nodes 8..72: L1 topic hubs.
    vecs[SUPER_HUB_COUNT:HUB_COUNT] = topic_centers
    topics[SUPER_HUB_COUNT:HUB_COUNT] = np.arange(NUM_TOPICS, dtype=np.uint32)
    levels[SUPER_HUB_COUNT:HUB_COUNT] = 1

    # Super-hub 0 links to super-hubs 1..8 in slots 0..7 and its topic hubs 8..16 in slots 7..15.
    neighbors[0, : SUPER_HUB_COUNT - 1] = np.arange(1, SUPER_HUB_COUNT, dtype=np.uint32)
    for g in range(SUPER_HUB_COUNT):
        off = (SUPER_HUB_COUNT - 1) if g == 0 else 0
        th_start = SUPER_HUB_COUNT + g * TOPICS_PER_SUPER
        neighbors[g, off : off + TOPICS_PER_SUPER] = np.arange(
            th_start, th_start + TOPICS_PER_SUPER, dtype=np.uint32
        )

    # Remaining nodes (72..16384): L0 leaves on 8D subspace manifold per topic.
    rem = NUM_NODES - HUB_COUNT
    base_cnt = rem // NUM_TOPICS
    cursor = HUB_COUNT
    for t in range(NUM_TOPICS):
        cnt = base_cnt + (1 if t < (rem % NUM_TOPICS) else 0)
        basis = rng.standard_normal((8, DIM), dtype=np.float32)
        basis /= np.linalg.norm(basis, axis=1, keepdims=True)
        coords = rng.standard_normal((cnt, 8), dtype=np.float32) * np.float32(0.08)
        grp = topic_centers[t] + coords @ basis
        grp /= np.linalg.norm(grp, axis=1, keepdims=True)
        vecs[cursor : cursor + cnt] = grp
        topics[cursor : cursor + cnt] = t
        # Topic hub slot 31 points to the topic medoid leaf node.
        medoid = int(np.argmax(grp @ topic_centers[t]))
        neighbors[SUPER_HUB_COUNT + t, 31] = np.uint32(cursor + medoid)

        sims = grp @ grp.T
        np.fill_diagonal(sims, -2.0)
        top_local = np.argsort(-sims, axis=1)[:, :7]
        for i in range(cnt):
            nid = cursor + i
            row = [int(cursor + j) for j in top_local[i]]
            for sc in ((i + 37) % cnt, (i + 113) % cnt):
                cand = cursor + sc
                if cand != nid and cand not in row:
                    row.append(cand)
            neighbors[nid, : len(row)] = np.asarray(row, dtype=np.uint32)
        cursor += cnt

    assert cursor == NUM_NODES

    queries: list[list[float]] = []
    exact_top5: list[list[int]] = []
    for qt in QUERY_TOPICS:
        q = topic_centers[qt] + rng.standard_normal(DIM, dtype=np.float32) * np.float32(0.025)
        q /= np.linalg.norm(q)
        dists = np.sum((vecs - q) ** 2, axis=1)
        top = np.argsort(dists)[:TOP_K].tolist()
        queries.append([float(v) for v in q])
        exact_top5.append([int(x) for x in top])

    base_payload = np.fromiter(
        ((i * 73 + 19) & 0xFF for i in range(PAYLOAD_LEN)), dtype=np.uint8, count=PAYLOAD_LEN
    )

    out_path.parent.mkdir(parents=True, exist_ok=True)
    with out_path.open("wb") as f:
        for nid in range(NUM_NODES):
            deg = int(np.count_nonzero(neighbors[nid] != UNUSED_NEIGHBOR))
            hdr = struct.pack(
                "<IBBHII",
                MAGIC,
                int(levels[nid]),
                deg,
                0,
                nid,
                int(topics[nid]),
            )
            f.write(hdr)
            f.write(vecs[nid].astype("<f4").tobytes())
            f.write(neighbors[nid].astype("<u4").tobytes())
            payload = base_payload.copy()
            payload[0] ^= nid & 0xFF
            payload[1] ^= (nid >> 8) & 0xFF
            f.write(payload.tobytes())

    # Verify recall using the exact same 3-tier search as user/hnswbench/main.rs.
    hits = 0
    total_fetches = 0
    for qi, (q, exact) in enumerate(zip(queries, exact_top5)):
        q_arr = np.asarray(q, dtype=np.float32)
        visited = np.zeros(NUM_NODES, dtype=bool)
        fetches = 0

        # Step 1 (L2): evaluate super-hub 0 and its super-hub neighbors (1..8).
        visited[ENTRY_NODE] = True
        fetches += 1
        best_sh = ENTRY_NODE
        best_sd = float(np.sum((vecs[ENTRY_NODE] - q_arr) ** 2))
        best_sh_nbrs = neighbors[ENTRY_NODE].copy()
        for raw in neighbors[ENTRY_NODE]:
            if raw == UNUSED_NEIGHBOR or raw >= SUPER_HUB_COUNT:
                continue
            nb = int(raw)
            visited[nb] = True
            fetches += 1
            d = float(np.sum((vecs[nb] - q_arr) ** 2))
            if d < best_sd:
                best_sd = d
                best_sh = nb
                best_sh_nbrs = neighbors[nb].copy()

        # Step 2 (L1): evaluate topic-hub neighbors of best_sh (saved during Step 1).
        best_th = -1
        best_td = float("inf")
        best_e0 = -1
        for raw in best_sh_nbrs:
            if raw == UNUSED_NEIGHBOR or raw < SUPER_HUB_COUNT or raw >= HUB_COUNT:
                continue
            nb = int(raw)
            visited[nb] = True
            fetches += 1
            d = float(np.sum((vecs[nb] - q_arr) ** 2))
            if d < best_td:
                best_td = d
                best_th = nb
                best_e0 = int(neighbors[nb, 31])

        # Step 3 (L0): beam search (EF_SEARCH) seeded from best_th + best_e0.
        visited[best_e0] = True
        fetches += 1
        e0_dist = float(np.sum((vecs[best_e0] - q_arr) ** 2))
        beam: list[tuple[float, int]] = sorted([(best_td, best_th), (e0_dist, best_e0)])
        frontier: list[tuple[float, int]] = [(e0_dist, best_e0)]
        while frontier:
            frontier.sort(key=lambda x: x[0])
            cd, cid = frontier.pop(0)
            if len(beam) >= EF_SEARCH and cd > beam[-1][0]:
                break
            for raw in neighbors[cid]:
                if raw == UNUSED_NEIGHBOR or raw < HUB_COUNT:
                    continue
                nb = int(raw)
                if visited[nb]:
                    continue
                visited[nb] = True
                fetches += 1
                d = float(np.sum((vecs[nb] - q_arr) ** 2))
                if len(beam) < EF_SEARCH or d < beam[-1][0]:
                    beam.append((d, nb))
                    beam.sort(key=lambda x: x[0])
                    if len(beam) > EF_SEARCH:
                        beam.pop()
                    frontier.append((d, nb))

        got = {nid for _, nid in beam[:TOP_K]}
        qh = len(got & set(exact))
        hits += qh
        total_fetches += fetches
        if qh < TOP_K:
            print(f"  q{qi}: best_sh={best_sh} best_th={best_th} hits={qh}/{TOP_K} fetches={fetches}")

    recall = hits / (NUM_QUERIES * TOP_K)
    if recall < 0.95:
        raise RuntimeError(f"Generated HNSW index Recall@{TOP_K} too low: {recall:.4f}")
    print(
        f"Generated {out_path} ({NUM_NODES * NODE_BYTES} bytes), "
        f"Recall@{TOP_K}={recall:.4f} ({hits}/{NUM_QUERIES * TOP_K}), "
        f"fetches={total_fetches} ({total_fetches * 8 / NUM_QUERIES:.1f} sec/query)"
    )
    return queries, exact_top5, hits


def _write_queries_rs(
    path: Path, queries: list[list[float]], exact_top5: list[list[int]], expected_hits: int
) -> None:
    lines = [
        "// Generated by scripts/gen_hnsw_index.py. Do not edit by hand.",
        "",
        f"pub const NUM_NODES: usize = {NUM_NODES};",
        f"pub const DIM: usize = {DIM};",
        f"pub const MAX_DEGREE: usize = {MAX_DEGREE};",
        f"pub const NODE_BYTES: usize = {NODE_BYTES};",
        f"pub const MAGIC: u32 = 0x{MAGIC:08X};",
        f"pub const UNUSED_NEIGHBOR: u32 = 0x{UNUSED_NEIGHBOR:08X};",
        f"pub const SUPER_HUB_COUNT: u32 = {SUPER_HUB_COUNT};",
        f"pub const HUB_COUNT: u32 = {HUB_COUNT};",
        f"pub const ENTRY_NODE: u32 = {ENTRY_NODE};",
        f"pub const TOP_K: usize = {TOP_K};",
        f"pub const EF_SEARCH: usize = {EF_SEARCH};",
        f"pub const EXPECTED_RECALL_HITS: usize = {expected_hits};",
        "",
        "pub struct Query {",
        "    pub vec: [f32; DIM],",
        "    pub exact_top5: [u32; TOP_K],",
        "}",
        "",
        "pub const QUERIES: &[Query] = &[",
    ]
    for q, top in zip(queries, exact_top5):
        vec_str = ", ".join(f"{v:.7f}" for v in q)
        top_str = ", ".join(str(x) for x in top)
        lines.append("    Query {")
        lines.append(f"        vec: [{vec_str}],")
        lines.append(f"        exact_top5: [{top_str}],")
        lines.append("    },")
    lines.append("];")
    lines.append("")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines), encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, default=Path("target/vf2/hnsw.idx"))
    parser.add_argument("--queries", type=Path, default=Path("user/hnswbench/queries.rs"))
    parser.add_argument("--manifest", type=Path, default=None)
    args = parser.parse_args()

    if np is None:
        raise RuntimeError("numpy is required to generate the 64 MiB HNSW index quickly")

    queries, exact_top5, expected_hits = _generate_numpy(args.out)
    _write_queries_rs(args.queries, queries, exact_top5, expected_hits)
    if args.manifest is not None:
        args.manifest.parent.mkdir(parents=True, exist_ok=True)
        args.manifest.write_text(
            json.dumps(
                {
                    "num_nodes": NUM_NODES,
                    "node_bytes": NODE_BYTES,
                    "total_bytes": NUM_NODES * NODE_BYTES,
                    "dim": DIM,
                    "max_degree": MAX_DEGREE,
                    "super_hub_count": SUPER_HUB_COUNT,
                    "hub_count": HUB_COUNT,
                    "queries": NUM_QUERIES,
                    "top_k": TOP_K,
                    "ef_search": EF_SEARCH,
                    "expected_recall_hits": expected_hits,
                    "seed": f"0x{SEED:016x}",
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )


if __name__ == "__main__":
    main()
