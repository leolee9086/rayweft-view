"""检查真实窗口里松手位置、父子变换和两种渲染结果。可选 --large 指定大 GLB。"""
import argparse
import base64
import io
import json
from pathlib import Path
import struct
import tempfile

import numpy as np
from PIL import Image

from check_mesh_instances import fixture
from viewer_client import Viewer


def assembly(root):
    # 偏心、带厚度的两层模型。平移根节点一次，局部坐标和缩放都应保留。
    path = fixture(root, True)
    data = path.read_bytes()
    end = 20 + struct.unpack_from("<I", data, 12)[0]
    doc = json.loads(data[20:end])
    doc["scenes"][0]["nodes"] = [2]
    doc["nodes"].append(dict(name="pair", children=[0, 1], translation=[11, 2, -3],
                             scale=[.5, .5, .5]))
    for node, z in zip(doc["nodes"], [-.2, .2]):
        node["translation"][2] = z
    head = json.dumps(doc).encode()
    head += b" " * (-len(head) % 4)
    path.write_bytes(struct.pack("<4sIIII", b"glTF", 2, 20 + len(head) + len(data) - end,
                                 len(head), 0x4E4F534A) + head + data[end:])
    return path


def check(v, root, large=None):
    a, b = fixture(root), assembly(root)
    def send(path, pixel):
        return v.call("model_import", action="drop", path=str(path), pixel=pixel)

    def choose(ticket, choice):
        return v.call("model_import", action="choose", ticket=ticket, choice=choice)

    def ready(count):
        return v.wait(lambda s: s["rt"] and not s["loading"] and not s["imports"]["queued"]
                      and not s["imports"]["textures_pending"] and s["imports"]["files"] == count)

    def nodes():
        return {n["entity"]: n for n in v.call("transform_list")["nodes"]}

    assert send(a, [33, 47])["placement"] is None
    d = ready(1)["document"]
    v.call("camera_orbit", dx=.45 / .006, dy=-.25 / .006)
    w, h = v.frame().size
    initial = nodes()
    xs = sorted(n["position"][0] for n in initial.values() if n["kind"] == "mesh")
    np.testing.assert_allclose(xs, [-.9, .9])
    pixel = [round(w / 2 + .27 * h), round(.385 * h)]
    hit = v.call("transform_pick", document=d, pixel=pixel)["hit"]
    point = np.array(hit["position"])
    ticket = send(b, pixel)["prompt"]["ticket"]
    assert choose(ticket, "cancel")["placement"] is None and nodes() == initial
    ticket = send(b, pixel)["prompt"]["ticket"]
    # 弹窗停留期间移动镜头，落点仍取自松手瞬间。
    v.call("camera_orbit", dx=25, dy=0)
    p = choose(ticket, "append")["placement"]
    assert p["source"] == "surface" and p["ticket"] == ticket
    np.testing.assert_allclose(p["position"], point, atol=1e-5)
    np.testing.assert_allclose(p["normal"], [0, 0, 1], atol=1e-5)
    assert ready(2)["document"] == d
    v.call("camera_orbit", dx=-25, dy=0)
    after = nodes()
    fresh = [n for e, n in after.items() if e not in initial]
    parent = next(n for n in fresh if n["parent"] is None)
    expected = point + [0, 0, .1]
    np.testing.assert_allclose(parent["position"], expected, atol=2e-5)
    children = sorted((n for n in fresh if n["parent"] == parent["entity"]),
                      key=lambda n: n["position"][0])
    assert len(children) == 2, fresh
    for child, sign in zip(children, [-1, 1]):
        local = np.array([.9, 0, .2]) * sign
        np.testing.assert_allclose(child["position"], local, atol=1e-5)
        np.testing.assert_allclose(child["world_position"], expected + .5 * local, atol=2e-5)
    print("surface", point, "parent", parent["position"])
    try:
        v.call("model_import", action="reposition", ticket=ticket, pixel=pixel)
        raise AssertionError("已经落下的模型仍能访问预览")
    except ValueError:
        pass

    # 左侧子节点与原表面同深度。检验它高出原模型上缘的红绿两半，光栅与光追同位。
    scale = (pixel[0] - .5 * w) / point[0]
    top = round(h / 2 - (point[1] + .25) * scale)
    bottom = round(h / 2 - .5 * scale)
    assert bottom - top > 12
    for rt in (False, True):
        v.call("viewer_render_mode", document=d, rt=rt)
        frame = np.asarray(v.frame() if rt else v.capture(), dtype=float)
        for i, x in enumerate([-.575, -.325]):
            col = round(pixel[0] + x * scale)
            patch = frame[top + 4:bottom - 4, col - 8:col + 8]
            rgb = patch.mean(axis=(0, 1))
            print("rt", rt, "sample", col, rgb.round(2))
            assert rgb[i] > 70 and rgb[i] > 1.6 * max(rgb[1 - i], rgb[2]), rgb

    gap = [w // 2, round(.82 * h)]
    p = send(b, gap)["placement"]
    assert p["source"] == "focus" and p["position"][1] < 0, p
    assert ready(3)["imports"]["placement"] is None
    pos = next(n["position"] for e, n in nodes().items() if e not in after and n["parent"] is None)
    np.testing.assert_allclose(pos, np.array(p["position"]) + [0, .25, 0], atol=2e-5)
    print("empty", p["position"], "parent", pos)
    if large:
        p = send(large.resolve(), pixel)["placement"]
        assert p["size"] is None
        def ui(name, pin):
            data = v.tool("viewer_screenshot", ui=True)["data"]
            image = Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")
            image.save(Path("target") / name)
            x, y = pin
            r, g, b = np.asarray(image)[y, x]
            assert r < 100 and g > 165 and b > 145, (r, g, b)
        ui("placement-start.png", pixel)
        moved = v.call("model_import", action="reposition", ticket=p["ticket"], pixel=gap)["placement"]
        assert moved["source"] == "focus"
        state = v.wait(lambda s: (q := s["imports"]["placement"]) is None or
                       (q["size"] and q["presented"]), timeout=60)
        p = state["imports"]["placement"]
        assert p and not p["exact"], "需要解码时间足够长的大型 GLB"
        print("during decode", p)
        ui("placement-estimate.png", gap)
        assert v.wait(lambda s: not s["loading"], timeout=90)["imports"]["files"] == 4
    print("model_placement_ok")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--large", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="target") as tmp, Viewer(exe=args.exe, timeout=180) as viewer:
        check(viewer, Path(tmp).resolve(), args.large)
