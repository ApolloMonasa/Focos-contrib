import json
from pathlib import Path
import tempfile
import unittest

import gen_hnsw_index as gen
import hnsw_storage_bench as bench
import plot_hnsw_storage as plotter


def _row(
    suite: str,
    mode: str,
    rnd: int,
    base_blocks: int,
    bcache_blocks: int,
    misses: int,
    budget: int,
    recall_hits: int = 58,
) -> dict[str, object]:
    reqs = 6721
    hits = reqs - misses
    return {
        "suite": suite,
        "mode": mode,
        "round": rnd,
        "base_blocks": base_blocks,
        "bcache_blocks": bcache_blocks,
        "queries": 12,
        "top_k": 5,
        "ef_search": 9,
        "recall_hits": recall_hits,
        "recall_total": 60,
        "node_fetches": 824,
        "l1_fetches": 192,
        "l0_fetches": 632,
        "checksum": "0x0123456789abcdef",
        "wall_ns": 10_000_000,
        "min_ns": 500_000,
        "p50_ns": 800_000,
        "p95_ns": 1_200_000,
        "max_ns": 1_400_000,
        "mean_ns": 850_000,
        "mount_open_ctrl_reads": 10,
        "cache_enabled": 1,
        "cache_capacity_blocks": bcache_blocks,
        "cache_resident_blocks": bcache_blocks,
        "cache_data_budget_bytes": bcache_blocks * 512,
        "cache_resident_data_bytes": bcache_blocks * 512,
        "cache_metadata_bytes": bcache_blocks * 24,
        "cache_total_bytes": bcache_blocks * 536,
        "cache_read_requests": reqs,
        "cache_read_hits": hits,
        "cache_read_misses": misses,
        "cache_write_requests": 0,
        "cache_write_hits": 0,
        "cache_write_misses": 0,
        "cache_flush_requests": 0,
        "cache_evictions": misses,
        "cache_invalidations": 0,
        "ctrl_present": 1,
        "ctrl_read_submissions": misses,
        "ctrl_write_submissions": 0,
        "ctrl_flush_submissions": 0,
        "ctrl_read_bytes": misses * 512,
        "ctrl_write_bytes": 0,
        "ctrl_failures": 0,
        "ctrl_retries": 0,
        "driver_cache_bytes": 0,
        "driver_readahead_bytes": 0,
        "driver_buffer_bytes": 0,
        "total_software_budget_bytes": budget,
        "cache_policy_id": 0,
        "cache_protected_blocks": 0,
        "cache_ghost_bytes": 0,
        "fat_extents_enabled": 0 if mode == "b1_lru" else 1,
        "fat_extent_bytes": 0 if mode == "b1_lru" else 32,
    }


class HnswStorageBenchTests(unittest.TestCase):
    def test_parse_and_validate_and_plot(self) -> None:
        raw = [
            _row("ablation", "b1_lru", 1, 512, 512, 6721, 278528),
            _row("ablation", "b2_lru_ext", 1, 512, 511, 6657, 278024),
            _row("ablation", "b3_2q_ext", 1, 512, 495, 5825, 277640),
            _row("ablation", "b4_slru_fadv_ext", 1, 512, 511, 5441, 278024),
            _row("curve", "b1_lru", 1, 64, 64, 112888, 34816),
            _row("curve", "b2_lru_ext", 1, 64, 63, 6721, 34312),
        ]
        # Ensure hits stays non-negative for high-miss curve sample.
        raw[4]["cache_read_requests"] = 112888
        raw[4]["cache_read_hits"] = 0

        serial = "\n".join(f"HNSWBENCH_RESULT {json.dumps(r)}" for r in raw) + "\nHNSWBENCH_DONE\n"
        parsed = bench.parse_serial(serial)
        validated = bench.validate_results(parsed)
        self.assertEqual(len(validated), 6)

        payload = {"metadata": {"environment": "unit_test"}, "summary": bench.summarize(validated), "rows": validated}
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            plotter.render_ablation_svg(payload, out / "ablation.svg")
            plotter.render_curve_svg(payload, out / "curve.svg")
            self.assertIn("6,721", (out / "ablation.svg").read_text(encoding="utf-8"))
            curve_svg = (out / "curve.svg").read_text(encoding="utf-8")
            self.assertIn("B1: LRU", curve_svg)
            self.assertIn("B2: LRU+Ext", curve_svg)
            self.assertIn("126,435", curve_svg)

    def test_rejects_budget_exceeding_b1(self) -> None:
        raw = [
            _row("ablation", "b1_lru", 1, 512, 512, 6721, 278528),
            _row("ablation", "b2_lru_ext", 1, 512, 511, 6657, 278529),
        ]
        with self.assertRaisesRegex(ValueError, "budget violation"):
            bench.validate_results(raw)

    def test_rejects_low_recall(self) -> None:
        raw = [_row("ablation", "b1_lru", 1, 512, 512, 6721, 278528, recall_hits=50)]
        with self.assertRaisesRegex(ValueError, "Recall@5"):
            bench.validate_results(raw)

    def test_checksum_covers_node_id_and_full_node_content(self) -> None:
        node_a = bytearray(gen.NODE_BYTES)
        node_a[0:4] = gen.MAGIC.to_bytes(4, "little")
        node_a[8:12] = (100).to_bytes(4, "little")
        node_a[16:20] = b"\x00\x00\x80\x3f"  # 1.0f32
        node_a[2048] = 0x55

        csum_base = gen.mix_node_checksum(gen.FNV_OFFSET_BASIS, 100, node_a)
        # Same buffer bytes with a different visited nid must change checksum.
        self.assertNotEqual(csum_base, gen.mix_node_checksum(gen.FNV_OFFSET_BASIS, 101, node_a))

        # Mutating an embedding coordinate inside sector 0 must change checksum.
        node_vec_changed = bytearray(node_a)
        node_vec_changed[16:20] = b"\x00\x00\x00\x40"  # 2.0f32
        self.assertNotEqual(csum_base, gen.mix_node_checksum(gen.FNV_OFFSET_BASIS, 100, node_vec_changed))

        # Mutating an interior sector byte (sector 4, offset 2048) must change checksum.
        node_mid_changed = bytearray(node_a)
        node_mid_changed[2048] ^= 0x01
        self.assertNotEqual(csum_base, gen.mix_node_checksum(gen.FNV_OFFSET_BASIS, 100, node_mid_changed))

        # validate_results rejects mismatched expected_checksum (e.g., forged constant-byte checksum).
        raw = [_row("ablation", "b1_lru", 1, 512, 512, 6721, 278528)]
        with self.assertRaisesRegex(ValueError, "expected full-node traversal checksum"):
            bench.validate_results(raw, expected_checksum="0xdeadbeefcafef00d")

        queries, csum = bench.load_queries_fixture()
        self.assertEqual(len(queries), 12)
        self.assertEqual(len(queries[0]), 64)
        self.assertIsNotNone(csum)


if __name__ == "__main__":
    unittest.main()
