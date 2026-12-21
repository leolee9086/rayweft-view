"""用彩色标定板验证真实窗口、命令行、无头 MCP 及新进程重开；不驱动鼠标键盘。"""
import argparse
import json
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from PIL import Image

from check_camera_view import bands
from check_mesh_instances import fixture
from viewer_client import Viewer


def reject(viewer, tool, **kwargs):
    try:
        viewer.call(tool, **kwargs)
    except ValueError:
        return
    raise AssertionError((tool, kwargs))


def same(a, b):
    np.testing.assert_allclose(a["near_clip"], b["near_clip"], atol=1e-9, rtol=1e-6)
    for key in ("eye", "vertical_fov", "orbit_distance"):
        np.testing.assert_allclose(a[key], b[key], atol=1e-4, rtol=0)
    assert abs(abs(np.dot(a["orientation"], b["orientation"])) - 1) < 1e-5, (a, b)


def check(exe, root):
    model = fixture(root)
    saved = root / "已存镜头.usdz"
    exported = root / "copy.usdc"
    via_cli = root / "cli.usdz"
    material = root / "sample.mtlx"

    def cli(*args):
        return subprocess.run([exe, *args], stdout=subprocess.PIPE, check=True,
                              timeout=180, encoding="utf8").stdout

    def inspect(path):
        return json.loads(cli("--inspect-model", path).splitlines()[-1])

    with Viewer(model, exe=exe, timeout=180) as v:
        doc = v.wait(lambda s: s["rt"])["document"]
        def bookmark(action, **kwargs):
            return v.call("camera_bookmarks", document=doc, action=action, **kwargs)["shots"]

        assert not bookmark("list")
        front = v.call("camera_view", document=doc, eye=[0, 0, 4], target=[0, 0, 0],
                       focal_mm=24, near_clip=1.85)["view"]
        assert abs(front["near_clip"] - 1.85) < 1e-6
        for bad in (0, -1, 1e6):
            reject(v, "camera_view", document=doc, near_clip=bad, focal_mm=36)
        reject(v, "camera_view", document=doc, vertical_fov=50, focal_mm=24, near_clip=2)
        same(v.call("camera_view", document=doc)["view"], front)
        same(bookmark("remember")[0], front)
        rolled = v.call("camera_view", document=doc, eye=[0, 0, 3.5], orientation=[0, 0, 1, 0],
                        orbit_distance=3, focal_mm=21, near_clip=0.012345)["view"]
        assert len(bookmark("remember")) == 2
        reject(v, "camera_bookmarks", document=doc, action="remove", shot=0)
        reject(v, "camera_bookmarks", document=doc + 1, action="remove", shot=1)
        reject(v, "camera_bookmarks", document=doc, action="recall", shot=3)
        bookmark("recall", shot=1)
        same(v.call("camera_view", document=doc)["view"], front)
        v.call("transform_history", document=doc, redo=False)
        same(v.call("camera_view", document=doc)["view"], rolled)
        reject(v, "model_save", document=doc + 1, path=str(saved))
        reject(v, "model_save", document=doc, path=saved.name)
        reject(v, "model_save", document=doc, path=str(material))
        assert not saved.exists() and not material.exists()
        v.call("model_save", document=doc, path=str(material), material_row=0)
        assert material.stat().st_size > 0
        v.call("model_save", document=doc, path=str(saved))
        first = saved.read_bytes()
        reject(v, "model_save", document=doc, path=str(saved))
        assert saved.read_bytes() == first
        assert len(bookmark("remove", shot=1)) == 1
        same(bookmark("list")[0], rolled)

    info = inspect(saved)
    assert info["textures"] and info["instances"] == 2 and info["triangles"] == 4, info
    same(info["views"]["active"], rolled)
    same(info["views"]["shots"][0], front)
    assert len(info["views"]["shots"]) == 2
    params = root / "views.json"
    params.write_text(json.dumps(dict(info["views"], active=1)), encoding="utf-8-sig")
    cli("--save-model", saved, via_cli, "--views", params)
    same(inspect(via_cli)["views"]["active"], front)
    with Viewer(via_cli, exe=exe, timeout=180) as v:
        doc = v.wait(lambda s: s["rt"])["document"]
        same(v.call("camera_view", document=doc)["view"], front)
        assert bands("window-active", np.asarray(v.frame(4))) == "RGRG"
        # 两块彩板在深度 4 m 处；只改近面，不能靠改变眼点、视角或网格伪造裁切。
        cut = v.call("camera_view", document=doc, near_clip=4.01)["view"]
        same(cut, dict(front, near_clip=4.01))
        assert bands("window-cut", np.asarray(v.frame(4))) == "????"
        v.call("transform_history", document=doc, redo=False)
        same(v.call("camera_view", document=doc)["view"], front)
        assert bands("window-undo", np.asarray(v.frame(4))) == "RGRG"
        v.call("camera_bookmarks", document=doc, action="recall", shot=2)
        assert bands("window-recall", np.asarray(v.frame(4))) == "GRGR"

    with Viewer("--headless", saved, root, exe=exe, timeout=180) as v:
        report = v.call("model_inspect")
        assert info == report, (info, report)
        reject(v, "model_save", name="../outside.usdz")
        reject(v, "model_save", name=str(exported))
        reject(v, "model_save", name=exported.name, views=dict(info["views"], active=3))
        assert not exported.exists()
        v.call("model_save", name=exported.name, views=info["views"])
        reject(v, "model_save", name=exported.name)
        same(inspect(exported)["views"]["active"], rolled)
        reject(v, "render_frame", name="bad", width=384, height=256, frames=1, shot=0)
        assert not (root / "bad").exists()
        record = v.call("render_frame", name="test", width=384, height=256, frames=2, shot=1, uniform_sky=0)
        same(record, front)
        assert record["shot"] == 1
        assert bands("headless-shot", np.asarray(Image.open(root / "test" / "display.png"))) == "RGRG"
        record = v.call("render_frame", name="cut", width=384, height=256, frames=2,
                        uniform_sky=0, **cut)
        same(record, cut)
        assert bands("headless-cut", np.asarray(Image.open(root / "cut" / "display.png"))) == "????"
        reject(v, "render_frame", name="bad", width=384, height=256, frames=1, near_clip=-1)
        assert not (root / "bad").exists()

    for tag, opts, expected, pose in [
        ("active", [], "GRGR", rolled), ("shot", ["--shot", "1"], "RGRG", front),
        ("cut", ["--shot", "1", "--near-clip", "4.01", "--focal-mm", "24"], "????", cut),
    ]:
        png = root / (tag + ".png")
        output = cli("--export-preview", saved, png, "--width", "384", "--height", "256", *opts)
        same(json.loads(output.splitlines()[-1])["view"], pose)
        assert bands("raster-" + tag, np.asarray(Image.open(png))) == expected
    assert inspect(saved) == info
    print("camera_bookmarks_ok", info["textures"], info["texture_bindings"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    with TemporaryDirectory(dir="target") as folder:
        check(parser.parse_args().exe, Path(folder).resolve())
