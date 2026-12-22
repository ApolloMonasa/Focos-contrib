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
FNV_OFFSET_BASIS = 0xCBF2_9CE4_8422_2325
FNV_PRIME = 0x0100_0000_01B3
MASK64 = 0xFFFF_FFFF_FFFF_FFFF
MAX_FRONTIER = 64
MAX_L0_DEG = 12


def mix_node_checksum(checksum: int, nid: int, node_bytes: bytes | memoryview) -> int:
    checksum = ((checksum ^ (nid & MASK64)) * FNV_PRIME) & MASK64
    for (word,) in struct.iter_unpack("<Q", node_bytes):
        checksum = ((checksum ^ word) * FNV_PRIME) & MASK64
    return checksum


def _l2_dist_sq_f32(q_vec: list[float], node_bytes: memoryview) -> float:
    if np is not None:
        q32 = np.asarray(q_vec, dtype=np.float32)
        v32 = np.frombuffer(node_bytes, dtype="<f4", count=DIM, offset=16)
        acc = np.float32(0.0)
        for i in range(DIM):
            diff = np.float32(v32[i] - q32[i])
            acc = np.float32(acc + np.float32(diff * diff))
        return float(acc)
    vals = struct.unpack_from(f"<{DIM}f", node_bytes, 16)
    acc_py = 0.0
    for a, b in zip(vals, q_vec):
        d = struct.unpack("<f", struct.pack("<f", a - b))[0]
        sq = struct.unpack("<f", struct.pack("<f", d * d))[0]
        acc_py = struct.unpack("<f", struct.pack("<f", acc_py + sq))[0]
    return acc_py


def compute_expected_traversal(
    index_path: Path, queries: list[list[float]], exact_top5: list[list[int]] | None = None
) -> tuple[int, int, int]:
    """Simulate user/hnswbench/main.rs over on-disk hnsw.idx and return (hits, fetches, checksum)."""
    data = memoryview(index_path.read_bytes())
    if len(data) < NUM_NODES * NODE_BYTES:
        raise ValueError(f"{index_path} too small: {len(data)} bytes")

    checksum = FNV_OFFSET_BASIS
    hits = 0
    total_fetches = 0

    def fetch(nid: int) -> memoryview:
        nonlocal checksum
        off = nid * NODE_BYTES
        buf = data[off : off + NODE_BYTES]
        magic, _lvl, _deg, _rsv, got_nid, _topic = struct.unpack_from("<IBBHII", buf, 0)
        if magic != MAGIC or got_nid != nid:
            raise ValueError(f"corrupt node header at nid={nid}")
        checksum = mix_node_checksum(checksum, nid, buf)
        return buf

    for qi, q_raw in enumerate(queries):
        q_vec = [struct.unpack("<f", struct.pack("<f", float(f"{v:.7f}")))[0] for v in q_raw]
        visited = bytearray(NUM_NODES // 8)

        def visit(nid: int) -> bool:
            b = nid // 8
            m = 1 << (nid % 8)
            if visited[b] & m:
                return False
            visited[b] |= m
            return True

        fetches = 0
        visit(ENTRY_NODE)
        buf0 = fetch(ENTRY_NODE)
        fetches += 1
        best_sd = _l2_dist_sq_f32(q_vec, buf0)
        entry_nbrs = struct.unpack_from(f"<{MAX_DEGREE}I", buf0, 272)
        best_sh_nbrs = entry_nbrs

        for raw in entry_nbrs:
            if raw == UNUSED_NEIGHBOR or raw >= SUPER_HUB_COUNT:
                continue
            visit(raw)
            nb_buf = fetch(raw)
            fetches += 1
            d = _l2_dist_sq_f32(q_vec, nb_buf)
            if d < best_sd:
                best_sd = d
                best_sh_nbrs = struct.unpack_from(f"<{MAX_DEGREE}I", nb_buf, 272)

        best_th = UNUSED_NEIGHBOR
        best_td = float("inf")
        best_e0 = UNUSED_NEIGHBOR
        for raw in best_sh_nbrs:
            if raw == UNUSED_NEIGHBOR or raw < SUPER_HUB_COUNT or raw >= HUB_COUNT:
                continue
            visit(raw)
            nb_buf = fetch(raw)
            fetches += 1
            d = _l2_dist_sq_f32(q_vec, nb_buf)
            if d < best_td:
                best_td = d
                best_th = raw
                best_e0 = struct.unpack_from("<I", nb_buf, 272 + 31 * 4)[0]

        visit(best_e0)
        e0_buf = fetch(best_e0)
        fetches += 1
        e0_dist = _l2_dist_sq_f32(q_vec, e0_buf)
        e0_raw_nbrs = struct.unpack_from(f"<{MAX_DEGREE}I", e0_buf, 272)

        beam: list[tuple[float, int]] = []

        def insert_beam(dist: float, nid: int) -> None:
            if len(beam) < EF_SEARCH:
                beam.append((dist, nid))
            elif dist < beam[EF_SEARCH - 1][0]:
                beam[EF_SEARCH - 1] = (dist, nid)
            else:
                return
            i = len(beam) - 1
            while i > 0 and beam[i][0] < beam[i - 1][0]:
                beam[i], beam[i - 1] = beam[i - 1], beam[i]
                i -= 1

        insert_beam(best_td, best_th)
        insert_beam(e0_dist, best_e0)

        def make_entry(dist: float, raw_nbrs: tuple[int, ...]) -> tuple[float, list[int]]:
            nbrs = [nb for nb in raw_nbrs if nb != UNUSED_NEIGHBOR and nb >= HUB_COUNT][:MAX_L0_DEG]
            return (dist, nbrs)

        frontier: list[tuple[float, list[int]]] = [make_entry(e0_dist, e0_raw_nbrs)]

        def push_frontier(entry: tuple[float, list[int]]) -> None:
            if len(frontier) < MAX_FRONTIER:
                frontier.append(entry)
                return
            worst = 0
            for idx in range(1, len(frontier)):
                if frontier[idx][0] > frontier[worst][0]:
                    worst = idx
            if entry[0] < frontier[worst][0]:
                frontier[worst] = entry

        def pop_frontier_min() -> tuple[float, list[int]] | None:
            if not frontier:
                return None
            best = 0
            for idx in range(1, len(frontier)):
                if frontier[idx][0] < frontier[best][0]:
                    best = idx
            entry = frontier[best]
            last = frontier.pop()
            if best < len(frontier):
                frontier[best] = last
            return entry

        while True:
            cur = pop_frontier_min()
            if cur is None:
                break
            cur_dist, cur_nbrs = cur
            if len(beam) >= EF_SEARCH and cur_dist > beam[EF_SEARCH - 1][0]:
                break
            for nb in cur_nbrs:
                if not visit(nb):
                    continue
                nb_buf = fetch(nb)
                fetches += 1
                d = _l2_dist_sq_f32(q_vec, nb_buf)
                if len(beam) < EF_SEARCH or d < beam[EF_SEARCH - 1][0]:
                    insert_beam(d, nb)
                    nb_raw = struct.unpack_from(f"<{MAX_DEGREE}I", nb_buf, 272)
                    push_frontier(make_entry(d, nb_raw))

        if exact_top5 is not None:
            got = {nid for _, nid in beam[:TOP_K]}
            qh = len(got & set(exact_top5[qi]))
            hits += qh
        total_fetches += fetches

    return hits, total_fetches, checksum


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

    # Verify recall and compute full-node FNV-1a checksum using the exact same 3-tier search as user/hnswbench/main.rs.
    hits, total_fetches, expected_checksum = compute_expected_traversal(out_path, queries, exact_top5)

    recall = hits / (NUM_QUERIES * TOP_K)
    if recall < 0.95:
        raise RuntimeError(f"Generated HNSW index Recall@{TOP_K} too low: {recall:.4f}")
    print(
        f"Generated {out_path} ({NUM_NODES * NODE_BYTES} bytes), "
        f"Recall@{TOP_K}={recall:.4f} ({hits}/{NUM_QUERIES * TOP_K}), "
        f"fetches={total_fetches} ({total_fetches * 8 / NUM_QUERIES:.1f} sec/query), "
        f"checksum=0x{expected_checksum:016x}"
    )
    return queries, exact_top5, hits, expected_checksum


def _write_queries_rs(
    path: Path,
    queries: list[list[float]],
    exact_top5: list[list[int]],
    expected_hits: int,
    expected_checksum: int,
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
        f"pub const EXPECTED_CHECKSUM: u64 = 0x{expected_checksum:016x};",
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

    queries, exact_top5, expected_hits, expected_checksum = _generate_numpy(args.out)
    _write_queries_rs(args.queries, queries, exact_top5, expected_hits, expected_checksum)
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
                    "expected_checksum": f"0x{expected_checksum:016x}",
                    "seed": f"0x{SEED:016x}",
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )


if __name__ == "__main__":
    main()
