#!/usr/bin/env python3
"""Generate a deterministic HNSW graph-search node access trace (stdlib only).

Maps N=1,024 graph nodes 1:1 onto the 1,024 4 KiB clusters of the existing
4 MiB FAT32 /corpus.bin benchmark file so VisionFive2 mmcblk0p5 does not need
to be reflashed. This produces a storage-layer access trace replay workload,
not an end-to-end query latency benchmark.
"""

import argparse
from collections import Counter
import hashlib
import heapq
import json
import math
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUST_OUT = ROOT / "user" / "fatbench" / "hnsw_trace.rs"
MANIFEST_OUT = ROOT / "docs" / "data" / "fat32-hnsw-trace-qemu" / "trace_manifest.json"

MASK = (1 << 64) - 1
TRACE_SEED = 0x2026_1105_484E_5357
NUM_NODES = 1024
DIM = 64
NUM_TOPICS = 32
TOPIC_SPREAD = 0.14
QUERY_SPREAD = 0.10
TRACE_LEN = 1024

HNSW_M = 6
HNSW_M_MAX0 = 12
HNSW_EF_CONSTRUCTION = 48
HNSW_EF_SEARCH = 12
HNSW_K = 5


class SplitMix64:
    def __init__(self, seed):
        self.state = seed & MASK

    def next_u64(self):
        self.state = (self.state + 0x9E37_79B9_7F4A_7C15) & MASK
        z = ((self.state ^ (self.state >> 30)) * 0xBF58_476D_1CE4_E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D0_49BB_1331_11EB) & MASK
        return z ^ (z >> 31)

    def next_float(self):
        return (self.next_u64() >> 11) * (1.0 / (1 << 53))

    def next_gauss(self):
        u1 = max(self.next_float(), 1e-12)
        u2 = self.next_float()
        return math.sqrt(-2.0 * math.log(u1)) * math.cos(2.0 * math.pi * u2)


def normalize(vec):
    norm = math.sqrt(sum(x * x for x in vec))
    if norm == 0.0:
        return vec
    inv = 1.0 / norm
    return [x * inv for x in vec]


def generate_dataset(seed=TRACE_SEED, n=NUM_NODES, dim=DIM, topics=NUM_TOPICS):
    rng = SplitMix64(seed)
    centers = [normalize([rng.next_gauss() for _ in range(dim)]) for _ in range(topics)]
    vectors = []
    for idx in range(n):
        center = centers[idx % topics]
        vec = [c + TOPIC_SPREAD * rng.next_gauss() for c in center]
        vectors.append(normalize(vec))
    return rng, centers, vectors


def l2_sq(a, b):
    # math.dist is C-accelerated in CPython stdlib.
    d = math.dist(a, b)
    return d * d


class HnswIndex:
    """Minimal Malkov & Yashunin (2016) HNSW graph with deterministic tie-breaking."""

    def __init__(self, vectors, rng, m=HNSW_M, m_max0=HNSW_M_MAX0,
                 ef_construction=HNSW_EF_CONSTRUCTION):
        self.vectors = vectors
        self.rng = rng
        self.m = m
        self.m_max0 = m_max0
        self.ef_construction = ef_construction
        self.m_l = 1.0 / math.log(m)
        self.levels = []
        self.graphs = []
        self.enter_point = None
        self.max_level = -1

        for node_id in range(len(vectors)):
            self._insert(node_id)

    def _random_level(self):
        u = max(self.rng.next_float(), 1e-12)
        return int(-math.log(u) * self.m_l)

    def _m_max(self, level):
        return self.m_max0 if level == 0 else self.m

    def _ensure_layer(self, level):
        while len(self.graphs) <= level:
            self.graphs.append({})

    def _search_layer_greedy(self, query, ep, level, record=None):
        cur = ep
        cur_dist = l2_sq(query, self.vectors[cur])
        if record is not None:
            record(cur, level)
        while True:
            improved = False
            for nbr in self.graphs[level].get(cur, ()):
                if record is not None:
                    record(nbr, level)
                d = l2_sq(query, self.vectors[nbr])
                if (d, nbr) < (cur_dist, cur):
                    cur, cur_dist = nbr, d
                    improved = True
            if not improved:
                break
        return cur

    def _search_layer(self, query, ep, ef, level, record=None):
        ep_dist = l2_sq(query, self.vectors[ep])
        visited = {ep}
        if record is not None:
            record(ep, level)
        candidates = [(ep_dist, ep)]
        results = [(-ep_dist, -ep)]

        while candidates:
            c_dist, c_id = heapq.heappop(candidates)
            f_dist = -results[0][0]
            if c_dist > f_dist and len(results) >= ef:
                break
            for nbr in self.graphs[level].get(c_id, ()):
                if nbr in visited:
                    continue
                visited.add(nbr)
                if record is not None:
                    record(nbr, level)
                d = l2_sq(query, self.vectors[nbr])
                f_dist = -results[0][0]
                if d < f_dist or len(results) < ef:
                    heapq.heappush(candidates, (d, nbr))
                    heapq.heappush(results, (-d, -nbr))
                    if len(results) > ef:
                        heapq.heappop(results)

        return sorted((-neg_d, -neg_id) for neg_d, neg_id in results)

    def _select_neighbors_heuristic(self, candidates, max_conn):
        selected = []
        discarded = []
        for dist_c, cid in candidates:
            vc = self.vectors[cid]
            good = True
            for sid in selected:
                if l2_sq(vc, self.vectors[sid]) < dist_c:
                    good = False
                    break
            if good:
                selected.append(cid)
                if len(selected) == max_conn:
                    return selected
            else:
                discarded.append(cid)
        for cid in discarded:
            selected.append(cid)
            if len(selected) == max_conn:
                break
        return selected

    def _insert(self, node_id):
        query = self.vectors[node_id]
        level = self._random_level()
        self.levels.append(level)
        self._ensure_layer(level)
        for lv in range(level + 1):
            self.graphs[lv][node_id] = []

        if self.enter_point is None:
            self.enter_point = node_id
            self.max_level = level
            return

        ep = self.enter_point
        for lv in range(self.max_level, level, -1):
            ep = self._search_layer_greedy(query, ep, lv)

        for lv in range(min(level, self.max_level), -1, -1):
            candidates = self._search_layer(query, ep, self.ef_construction, lv)
            neighbors = self._select_neighbors_heuristic(candidates, self._m_max(lv))
            self.graphs[lv][node_id] = neighbors
            for nbr in neighbors:
                nbr_list = self.graphs[lv][nbr]
                if node_id not in nbr_list:
                    nbr_list.append(node_id)
                if len(nbr_list) > self._m_max(lv):
                    scored = sorted(
                        (l2_sq(self.vectors[nbr], self.vectors[x]), x) for x in nbr_list
                    )
                    self.graphs[lv][nbr] = self._select_neighbors_heuristic(
                        scored, self._m_max(lv)
                    )
            ep = candidates[0][1]

        if level > self.max_level:
            self.enter_point = node_id
            self.max_level = level

    def search_with_trace(self, query, k=HNSW_K, ef=HNSW_EF_SEARCH):
        seen_in_query = set()
        reads = []

        def record(node_id, level):
            # Model per-query in-memory visited buffer: each node is fetched from
            # storage at most once per query, with no cross-query application cache.
            if node_id not in seen_in_query:
                seen_in_query.add(node_id)
                reads.append((node_id, level))

        ep = self.enter_point
        for lv in range(self.max_level, 0, -1):
            ep = self._search_layer_greedy(query, ep, lv, record=record)
        candidates = self._search_layer(query, ep, max(ef, k), 0, record=record)
        return [cid for _, cid in candidates[:k]], reads


def build_trace(seed=TRACE_SEED, trace_len=TRACE_LEN):
    rng, centers, vectors = generate_dataset(seed=seed)
    index = HnswIndex(vectors, rng)

    trace = []
    upper_reads = 0
    layer0_reads = 0
    queries_run = 0
    recall_hits = 0
    total_recall_denom = 0
    per_query_reads = []

    while len(trace) < trace_len:
        topic = rng.next_u64() % len(centers)
        query = normalize([c + QUERY_SPREAD * rng.next_gauss() for c in centers[topic]])
        approx, reads = index.search_with_trace(query, k=HNSW_K, ef=HNSW_EF_SEARCH)
        exact = [
            nid for _, nid in sorted(
                (l2_sq(query, v), nid) for nid, v in enumerate(vectors)
            )[:HNSW_K]
        ]
        recall_hits += len(set(approx) & set(exact))
        total_recall_denom += HNSW_K
        queries_run += 1
        per_query_reads.append(len(reads))

        remaining = trace_len - len(trace)
        for node_id, level in reads[:remaining]:
            trace.append(node_id)
            if level > 0:
                upper_reads += 1
            else:
                layer0_reads += 1

    recall = recall_hits / total_recall_denom
    if recall < 0.95:
        raise RuntimeError(f"HNSW Recall@{HNSW_K} too low: {recall:.4f}")

    counts = Counter(trace)
    top_16_share = sum(c for _, c in counts.most_common(16)) / len(trace)
    top_64_share = sum(c for _, c in counts.most_common(64)) / len(trace)
    digest = hashlib.sha256(
        ",".join(str(x) for x in trace).encode("ascii")
    ).hexdigest()

    layer_node_counts = {
        f"L{lv}": len(index.graphs[lv]) for lv in range(len(index.graphs))
    }
    manifest = {
        "schema": "focos-hnsw-trace-v1",
        "workload_kind": "real_hnsw_search_node_trace_replay_storage_only",
        "disclaimer": (
            "Records real HNSW graph-search node cluster reads mapped 1:1 onto "
            "the 1,024 4 KiB clusters of /corpus.bin. Measures storage I/O and "
            "cache behavior only, not end-to-end query latency."
        ),
        "seed": f"0x{seed:016x}",
        "dataset": {
            "num_nodes": NUM_NODES,
            "dim": DIM,
            "num_topics": NUM_TOPICS,
            "topic_spread": TOPIC_SPREAD,
            "query_spread": QUERY_SPREAD,
            "distance": "l2_squared_unit_normalized",
            "cluster_packing": "1 node = 1 x 4 KiB FAT32 cluster in /corpus.bin",
        },
        "hnsw_params": {
            "M": HNSW_M,
            "M_max0": HNSW_M_MAX0,
            "efConstruction": HNSW_EF_CONSTRUCTION,
            "efSearch": HNSW_EF_SEARCH,
            "k": HNSW_K,
            "max_level": index.max_level,
            "enter_point": index.enter_point,
            "layer_node_counts": layer_node_counts,
        },
        "verification": {
            "exact_knn_queries": queries_run,
            f"recall_at_{HNSW_K}": round(recall, 4),
            "recall_hits": recall_hits,
            "recall_total": total_recall_denom,
        },
        "trace_stats": {
            "trace_len": len(trace),
            "trace_sha256": digest,
            "queries_covered": queries_run,
            "avg_unique_nodes_per_query": round(sum(per_query_reads) / len(per_query_reads), 2),
            "unique_clusters_accessed": len(counts),
            "upper_layer_reads": upper_reads,
            "upper_layer_share_pct": round(100.0 * upper_reads / len(trace), 2),
            "layer0_reads": layer0_reads,
            "layer0_share_pct": round(100.0 * layer0_reads / len(trace), 2),
            "top_16_clusters_share_pct": round(100.0 * top_16_share, 2),
            "top_64_clusters_share_pct": round(100.0 * top_64_share, 2),
            "most_visited_clusters": [
                {"cluster": cid, "reads": cnt} for cid, cnt in counts.most_common(8)
            ],
        },
    }
    return trace, manifest


def render_rust(trace, manifest):
    lines = [
        "//! 由 `scripts/gen_hnsw_trace.py` 确定性生成的 HNSW 图检索节点访问轨迹。",
        "//!",
        f"//! 种子: {manifest['seed']} | 节点: {manifest['dataset']['num_nodes']} | "
        f"维度: {manifest['dataset']['dim']} | Recall@{HNSW_K}: "
        f"{manifest['verification'][f'recall_at_{HNSW_K}']:.4f}",
        f"//! 轨迹 SHA-256: {manifest['trace_stats']['trace_sha256']}",
        "//! 仅用于 `/corpus.bin`（1,024 × 4 KiB 簇）存储层 I/O 回放评估，非端到端查询延迟。",
        "",
        "#[allow(dead_code)]",
        f"pub const HNSW_TRACE_BLOCKS: [u16; {len(trace)}] = [",
    ]
    for start in range(0, len(trace), 16):
        chunk = ", ".join(f"{val:4d}" for val in trace[start:start + 16])
        lines.append(f"    {chunk},")
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="write Rust table and JSON manifest")
    parser.add_argument("--rust-out", type=Path, default=RUST_OUT)
    parser.add_argument("--manifest-out", type=Path, default=MANIFEST_OUT)
    args = parser.parse_args()

    trace, manifest = build_trace()
    if args.write:
        args.rust_out.parent.mkdir(parents=True, exist_ok=True)
        args.rust_out.write_text(render_rust(trace, manifest), encoding="utf-8")
        args.manifest_out.parent.mkdir(parents=True, exist_ok=True)
        args.manifest_out.write_text(
            json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
    print(json.dumps(manifest["verification"], ensure_ascii=False))
    print(json.dumps(manifest["trace_stats"], ensure_ascii=False))


if __name__ == "__main__":
    main()
