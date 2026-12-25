// 只供无窗口测试：运行时合成文件，不能作为示例进入运行包。
using System;
using System.Drawing;
using Rhino;
using Rhino.DocObjects;
using Rhino.FileIO;
using Rhino.Geometry;
using Path = System.IO.Path;

internal static class Fixture
{
    private static ObjectAttributes Attr(int layer, string name)
    {
        return new ObjectAttributes { LayerIndex = layer, Name = name };
    }

    private static Mesh Face(bool quad)
    {
        var mesh = new Mesh();
        mesh.Vertices.Add(0, 0, 0);
        mesh.Vertices.Add(1000, 0, 0);
        mesh.Vertices.Add(1000, 500, 0);
        if (quad)
        {
            mesh.Vertices.Add(0, 500, 0);
            mesh.Faces.AddFace(0, 1, 2, 3);
        }
        else mesh.Faces.AddFace(0, 1, 2);
        return mesh; // 故意不写法线，走导入器的生成分支。
    }

    private static void Write(File3dm file, string dir, string name)
    {
        if (!file.Write(Path.Combine(dir, name), 8)) throw new Exception("无法写出合成 3DM");
    }

    public static void Main(string[] args)
    {
        var box = Brep.CreateFromBox(new BoundingBox(0, 0, 0, 5000, 5000, 5000));
        using (var file = new File3dm())
        {
            file.Settings.ModelUnitSystem = UnitSystem.Millimeters;
            int root = file.AllLayers.AddLayer("车间", Color.Gray);
            int layer = file.AllLayers.AddLayer("板件", Color.Gray, file.AllLayers.FindIndex(root).Id);
            int hidden = file.AllLayers.AddLayer("关闭", Color.Red);
            var off = file.AllLayers.FindIndex(hidden);
            off.IsVisible = false;
            int child = file.AllLayers.AddLayer("子层", Color.Red, off.Id);
            file.Objects.AddBrep(box, Attr(child, "隐藏曲面"));
            file.Objects.AddMesh(Face(false), Attr(layer, "三角板"));

            // 内块抬高，外块横移。前两份应共享几何，最后一份继承不同的材质。
            var leaf = Attr(layer, "四边板");
            leaf.MaterialSource = ObjectMaterialSource.MaterialFromParent;
            var defs = file.AllInstanceDefinitions;
            defs.Add("板", "", Point3d.Origin, Face(true), leaf);
            var part = new InstanceReferenceGeometry(defs.FindName("板").Id, Transform.Translation(0, 0, 2000));
            var middle = Attr(layer, "内块");
            middle.MaterialSource = ObjectMaterialSource.MaterialFromParent;
            int assembly = defs.Add("装配", "", Point3d.Origin, part, middle);
            int red = file.AllMaterials.AddMaterial(new Material { Name = "红", DiffuseColor = Color.Red });
            int blue = file.AllMaterials.AddMaterial(new Material { Name = "蓝", DiffuseColor = Color.Blue });
            for (int i = 0; i < 3; i++)
            {
                var a = Attr(layer, "装配" + i);
                a.MaterialSource = ObjectMaterialSource.MaterialFromObject;
                a.MaterialIndex = i < 2 ? red : blue;
                if (file.Objects.AddInstanceObject(assembly, Transform.Translation(i * 2000, 0, 0), a) == Guid.Empty)
                    throw new Exception("无法放置测试块");
            }
            Write(file, args[0], "嵌套.3DM");
        }
        using (var bare = new File3dm())
        {
            // 不能因为已有一个可用的三角形就静默漏掉其余可见曲面。
            bare.Settings.ModelUnitSystem = UnitSystem.Millimeters;
            bare.Objects.AddMesh(Face(false));
            bare.Objects.AddBrep(box);
            Write(bare, args[0], "缺网格.3dm");
        }
        using (var parts = new File3dm())
        {
            parts.Settings.ModelUnitSystem = UnitSystem.Millimeters;
            int layer = parts.AllLayers.AddLayer("加工件", Color.Gray);
            var cylinder = new Cylinder(new Circle(Plane.WorldXY, 1000), 2000);
            var pipe = Extrusion.CreatePipeExtrusion(cylinder, 400, true, true);
            if (pipe == null || parts.Objects.AddExtrusion(pipe, Attr(layer,"通孔管")) == Guid.Empty)
                throw new Exception("无法生成空心管");
            var sphere = new Sphere(new Point3d(4000,0,0), 1000);
            parts.Objects.AddBrep(Brep.CreateFromSphere(sphere), Attr(layer,"球面"));
            var torus = new Torus(Plane.WorldXY, 1600, 400);
            var nurbs = NurbsSurface.CreateFromTorus(torus);
            nurbs.Translate(8000,0,0);
            parts.Objects.AddSurface(nurbs, Attr(layer,"双周期面"));
            var part = Attr(layer,"无缓存块内盒");
            part.MaterialSource = ObjectMaterialSource.MaterialFromParent;
            var assembly = parts.AllInstanceDefinitions.Add("箱体", "", Point3d.Origin, box, part);
            int red = parts.AllMaterials.AddMaterial(new Material { Name = "框红", DiffuseColor = Color.Red });
            var block = Attr(layer, "箱体实例");
            block.MaterialSource = ObjectMaterialSource.MaterialFromObject;
            block.MaterialIndex = red;
            for (int i = 0; i < 2; i++)
                parts.Objects.AddInstanceObject(assembly, Transform.Translation(12000+i*6000,0,0), block.Duplicate());
            var outline = new PolylineCurve(new [] {
                new Point3d(0,0,0), new Point3d(2000,0,0), new Point3d(2000,1000,0),
                new Point3d(1000,1000,0), new Point3d(1000,2000,0), new Point3d(0,2000,0), Point3d.Origin
            });
            parts.Objects.AddExtrusion(Extrusion.Create(outline,1000,true),Attr(layer,"凹角"));
            var subdivision = SubD.CreateFromCylinder(cylinder,8,3,SubDEndCapStyle.Quads,SubDEdgeTag.Crease,SubDComponentLocation.ControlNet);
            parts.Objects.AddSubD(subdivision,Attr(layer,"细分体"));
            Write(parts, args[0], "曲面.3dm");
        }
    }
}
