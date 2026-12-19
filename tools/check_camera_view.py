"""用真实窗口和无头协议验收同一机位；只读四个远离几何边缘的窄测区。"""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import OpenEXR

from check_mesh_instances import fixture
from viewer_client import Viewer


def bands(label, rgb):
    # 正面两块发光板 [-1.4,-0.4] / [0.4,1.4]，每块左红右绿。
    # 24 mm、眼距 4 m 时垂直覆盖 4 m。固定屏幕位置，不跟着镜头重新选点。
    h, w = rgb.shape[:2]
    x = np.rint(w / 2 + h * np.array([-1.1, -.75, .75, 1.1]) / 4).astype(int)
    assert x[0] >= 3 and x[-1] + 3 <= w, (w, h)
    values = np.stack([rgb[h // 2 - 3:h // 2 + 3, i - 3:i + 3, :3].mean((0, 1)) for i in x])
    red, green, blue = values.T
    codes = np.where(red > 1.4 * np.maximum(green, blue), "R",
                     np.where(green > 1.4 * np.maximum(red, blue), "G", "?"))
    colors = "".join(codes)
    print(label, (w, h), colors, values[:, :2].round(3).tolist(), flush=True)
    return colors


def window(v):
    doc = v.wait(lambda s: s["rt"])["document"]

    def camera(**kwargs):
        return v.call("camera_view", document=doc, **kwargs)

    def history(redo):
        result = v.call("transform_history", document=doc, redo=redo)
        assert result["updated"] == 1 and not result["rebuilt"], result
        return camera()["view"]

    def image(label):
        return bands(label, np.asarray(v.frame(8)))

    wide = camera(eye=[0, 0, 4], target=[0, 0, 0], focal_mm=24)["view"]
    assert image("wide") == "RGRG"
    zoom = camera(focal_mm=36)
    assert zoom["updated"] == 1 and not zoom["rebuilt"] and zoom["view"]["eye"] == wide["eye"]
    assert image("lens") == "GGRR"
    assert history(False) == wide
    assert image("undo-lens") == "RGRG"

    # 查询、错误输入和连续的只读抓帧不应截断重做分支。
    for invalid in [dict(focal_mm=30, vertical_fov=45), dict(orbit_distance=3),
                    dict(eye=[0, 0, 2], orientation=[0, 0, 0, 0], orbit_distance=2)]:
        try:
            camera(**invalid)
        except ValueError:
            continue
        raise AssertionError(invalid)
    assert history(True) == zoom["view"]

    # 改眼距、轨道距离、滚转和焦距，只用一次撤销恢复整个机位。
    rolled = camera(eye=[0, 0, 3.5], orientation=[0, 0, 1, 0], orbit_distance=3, focal_mm=21)["view"]
    assert history(False) == zoom["view"]
    restored = history(True)
    assert restored == rolled and image("redo-shot") == "GRGR"
    return restored


def check(exe, root):
    model = fixture(root)
    with Viewer(model, timeout=180, exe=exe) as v:
        shot = window(v)
    with Viewer("--headless", model, root, timeout=180, exe=exe) as v:
        v.call("render_frame", name="replay", width=384, height=256, frames=2,
               signals=True, uniform_sky=0, **shot)
    with OpenEXR.File(str(root / "replay" / "emission.exr")) as frame:
        assert bands("headless-emission", frame.channels()["RGB"].pixels) == "GRGR"
    print("camera_view_ok", shot)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    with TemporaryDirectory(dir="target") as folder:
        check(parser.parse_args().exe, Path(folder).resolve())
