"""从真实视口选中实例和组，核对路径数量、变换、相机独立性与错误回执。"""
import argparse
from pathlib import Path
import tempfile
from xml.etree import ElementTree as ET

from selection_outline import fixture
from viewer_client import Viewer


def check(v, dest):
    state = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)
    doc = state["document"]
    nodes = {n["name"]: n["entity"] for n in v.call("transform_list")["nodes"]}

    def select(name):
        v.call("entity_tree", document=doc, select=nodes[name])

    def export(name, document=doc):
        return v.call("viewer_export_selection_svg", document=document, path=str(name))

    def reject(path, error, document=doc):
        try:
            export(path, document)
        except (ValueError, RuntimeError) as e:
            assert error in str(e), e
        else:
            raise AssertionError(f"意外写入 {path}")

    select("roof")
    reject("relative.svg", "绝对路径")
    reject(dest / "bad.svg", "文档", doc + 1)
    reject(dest / "bad.png", ".svg")
    assert not list(dest.iterdir())
    first = dest / "屋脊.svg"
    result = export(first)
    assert result["triangles"] == 4 and result["views"] == 7, result
    before = first.read_bytes()
    reject(first, "已存在")
    assert first.read_bytes() == before
    v.call("viewer_render_mode", document=doc, rt=False)
    v.call("camera_view", document=doc, eye=[4, 1, 3], target=[0, 0, 0], vertical_fov=50)
    second = dest / "raster.svg"
    export(second)
    assert before == second.read_bytes(), "标准视图不能随当前镜头、投影或渲染模式而变化"
    select("assembly")
    group = dest / "组合.svg"
    info = export(group)
    assert info["triangles"] == 224 and info["document"] == doc, info
    svg = ET.parse(group).getroot()
    ns = "{http://www.w3.org/2000/svg}"
    assert svg.tag == ns+"svg" and not svg.findall(".//"+ns+"image")
    groups = {g.get("id"): len(g.findall(ns+"path")) for g in svg.findall(ns+"g")}
    assert set(groups) == {"front", "back", "left", "right", "top", "bottom", "iso"}, groups
    assert min(groups.values()) > 0 and sum(groups.values()) == info["segments"], info
    drag = v.call("transform_drag_begin", document=doc, entities=[nodes["roof"]])
    v.call("transform_drag_preview", document=doc, session=drag["session"], offset=[.55, 0, 0])
    moved = dest / "moved.svg"
    assert export(moved)["triangles"] == 224
    assert moved.read_bytes() != group.read_bytes()
    v.call("transform_drag_cancel", document=doc, session=drag["session"])
    after = dest / "restored.svg"
    export(after)
    assert group.read_bytes() == after.read_bytes()
    select("window")
    window = dest / "窗框.svg"
    assert export(window)["triangles"] == 84
    print("svg_ok", info, groups, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        folder = (args.captures or root / "svg").resolve()
        folder.mkdir(parents=True, exist_ok=False)
        with Viewer(str(root / "scene.gltf"), exe=args.exe, timeout=240) as client:
            check(client, folder)
