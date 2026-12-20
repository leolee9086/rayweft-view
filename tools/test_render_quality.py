"""python tools/test_render_quality.py：小尺寸真实 EXR，不需要窗口、显卡或归档目录。"""
import importlib
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import numpy as np
import OpenEXR

q = importlib.import_module("check-render-quality")


class QualityAudit(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch.object(q, "SIZE", (9, 7)))
        self.exp = dict(high=4096, frames=256, seeds=list(q.SEEDS), camera=q.BENCH)
        self.boxes = {"full": (0, 0, *q.SIZE)}
        self.anchor = dict(
            seed=q.SEEDS[0], size=list(q.SIZE), frames=256, frame_cap=256, stop_reason="frame_cap",
            product="raw-path-statistics", linear="native-path-mean-before-reconstruction",
            variance=True, signals=True, bounce_cap=8, sample_interfaces=True, fast_bounce=False,
            transmission_budget=8, eye=q.BENCH[0], target=q.BENCH[1], vertical_fov=q.BENCH[2],
            orientation=[0, 0, 0, 1], orbit_distance=2.5, bounds=[[-1, -1, -1], [1, 1, 1]],
            transport=dict(indirect_reuse_requested=True, indirect_reuse_available=True,
                           radiance_cache="online"),
            scene_diagnostics=[["contact_mode", 0], ["contact_static_enabled", 0]],
            approx=1, aperture=None, uniform_sky=None, surfaces=[], pilot_frames=0,
            render_wait_ms=2, through_write_ms=3)
        self.primary = self.run_dir("first", 111, True, 2)
        self.extra = self.run_dir("second", 222, True, 4)
        self.control = self.run_dir("off-a", 111, False, 10)
        self.other = self.run_dir("off-b", 222, False, 40)

    @staticmethod
    def exr(path, value):
        pixels = np.full((*q.SIZE[::-1], 3), value, dtype=np.float32)
        OpenEXR.File({}, {"RGB": pixels}).write(str(path))

    def run_dir(self, name, seed, reuse, value):
        path = self.root / name
        path.mkdir()
        transport = dict(self.anchor["transport"], indirect_reuse_requested=reuse,
                         indirect_reuse_available=reuse)
        record = dict(self.anchor, seed=seed, frames=4096, frame_cap=4096, transport=transport,
                      orientation=[0, 0, 0, -1])  # 与锚点同姿态
        q.write(path / "result.json", record)
        for channel in ("sample-mean", "sample-variance", "diffuse", "specular", "direct", "emission"):
            self.exr(path / (channel + ".exr"), value if channel in ("sample-mean", "diffuse") else 0)
        return path

    def audit(self):
        # 反序输入，10 和 40 绝不能混入参考平均。
        return q.references(self.exp, self.anchor, self.boxes, self.primary, [self.extra],
                            [self.other, self.control])

    def test_pair_by_seed_not_order(self):
        image, report = self.audit()
        np.testing.assert_array_equal(image, 3.)
        self.assertEqual([p["seed"] for p in report["paired"]], [111, 222])
        for pair, expected in zip(report["paired"], (.8, .9)):
            self.assertAlmostEqual(pair["linear"]["full"]["mae"], expected, places=5)
        self.assertEqual(len(report["cross_seed"]), 1)

    def test_invalid_inputs(self):
        # 只改临时目录内的元数据，每次只扰动一个条件。
        bad = [dict(seed=111), dict(seed=q.SEEDS[0]), dict(eye=[0, 0, 3]),
               dict(orientation=[0, 0, 0, 2]), dict(size=[7, 9]), dict(frames=2048),
               dict(fast_bounce=True), dict(signals=False), dict(variance=False),
               dict(transport=dict(self.anchor["transport"], radiance_cache="frozen")),
               dict(scene_diagnostics=[["contact_mode", 1], ["contact_static_enabled", 1]])]
        for path, changes in ((self.extra, bad), (self.other, [dict(seed=333),
                                      dict(transport=self.anchor["transport"])])):
            meta = path / "result.json"
            original = q.read(meta)
            for change in changes:
                with self.subTest(path=path.name, change=change):
                    meta.unlink()
                    q.write(meta, dict(original, **change))
                    with self.assertRaises((AssertionError, ValueError)):
                        self.audit()
            meta.unlink()
            q.write(meta, original)
        with self.assertRaises(ValueError):
            q.references(self.exp, self.anchor, self.boxes, self.primary, [self.extra], [self.control])

    def test_bad_pixels_and_missing_files(self):
        for name, invalid in (("sample-variance", -1), ("specular", 3), ("direct", np.nan)):
            with self.subTest(name=name):
                path = self.other / (name + ".exr")
                self.exr(path, invalid)
                with self.assertRaises(AssertionError):
                    self.audit()
                path.unlink()
                with self.assertRaises((OSError, RuntimeError)):
                    self.audit()
                self.exr(path, 0)

    def test_stage_profile(self):
        seen = {}
        q.check_profile(seen, "new", "start", dict(seed=1, bounces=4))
        q.check_profile(seen, "new", "finish", dict(seed=2, bounces=4))
        with self.assertRaises(AssertionError):
            q.check_profile(seen, "new", "middle", dict(seed=1, bounces=8))

    def test_existing_output_is_not_overwritten(self):
        q.write(self.root / "experiment.json", self.exp)
        for name in ("quality.json", "actual.png", "comparison.png"):
            with self.subTest(name=name):
                path = self.root / name
                path.write_bytes(b"archived")
                with self.assertRaises(FileExistsError):
                    q.report(self.root, self.root, SimpleNamespace(report_dir=self.root))
                self.assertEqual(path.read_bytes(), b"archived")
                path.unlink()

    def test_peak_metrics_have_distinct_denominators(self):
        reference = np.ones(q.SIZE[::-1], dtype=np.float32)
        samples = np.stack([reference.copy() for _ in q.SEEDS])
        samples[:, 3, 4] = (10., 6., 6.)
        samples[0, 1, 1] = 8.
        stats = q.measure(samples, reference, self.boxes)["full"]
        self.assertEqual(stats["peaks"], [2, 1, 1])
        self.assertEqual(stats["repeated"], [1, 1, 1])
        self.assertEqual(stats["isolated"], [2, 1, 1])
        np.testing.assert_allclose(stats["peak_energy"], np.array([18, 6, 6]) / reference.size)


if __name__ == "__main__":
    unittest.main()
