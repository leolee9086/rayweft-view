"""在官方 SDK 下只读检查导出结果；不使用光纬回读逻辑或 rayweft 自定义属性。"""

from pathlib import Path
import sys
from pxr import Usd, UsdGeom, UsdShade
import MaterialX as mx


def check(path):
    if path.suffix == ".mtlx":
        lib = mx.createDocument()
        mx.loadLibraries(
            mx.getDefaultDataLibraryFolders(), mx.getDefaultDataSearchPath(), lib
        )
        d = mx.createDocument()
        mx.readFromXmlString(d, path.read_text(encoding="utf-8"))
        d.setDataLibrary(lib)
        ok, diagnostic = d.validate()
        assert ok, diagnostic
        assert (
            d.getMaterialNodes()[0]
            .getInput("surfaceshader")
            .getConnectedNode()
            .getCategory()
            == "open_pbr_surface"
        )
        for n in d.getNodes():
            for p in n.getInputs():
                if p.getType() == "filename":
                    assert (path.parent / p.getValueString()).is_file()
        return
    stage = Usd.Stage.Open(str(path))
    assert not stage.GetCompositionErrors(), stage.GetCompositionErrors()
    assert UsdGeom.GetStageMetersPerUnit(stage) == 1.0
    count = 0
    for prim in Usd.PrimRange.Stage(stage, Usd.TraverseInstanceProxies()):
        if (
            not prim.IsA(UsdGeom.Mesh)
            or UsdGeom.Imageable(prim).ComputeVisibility() == "invisible"
        ):
            continue
        mesh = UsdGeom.Mesh(prim)
        assert prim.IsInstanceProxy(), str(prim.GetPath())
        ok, why = mesh.ValidateTopology(
            mesh.GetFaceVertexIndicesAttr().Get(),
            mesh.GetFaceVertexCountsAttr().Get(),
            len(mesh.GetPointsAttr().Get()),
        )
        assert ok, why
        mat = UsdShade.MaterialBindingAPI(prim).ComputeBoundMaterial()[0]
        assert mat
        for context, shader in [
            ("", "UsdPreviewSurface"),
            ("mtlx", "ND_open_pbr_surface_surfaceshader"),
        ]:
            source = mat.ComputeSurfaceSource(context)[0]
            assert source and source.GetIdAttr().Get() == shader
        for node in mat.GetPrim().GetChildren():
            for attr in node.GetAttributes():
                if (
                    attr.GetTypeName().type.typeName == "SdfAssetPath"
                    and attr.HasValue()
                ):
                    assert attr.Get().resolvedPath, str(attr)
        count += 1
    assert count == 2, count


for name in sys.argv[1:]:
    check(Path(name))
