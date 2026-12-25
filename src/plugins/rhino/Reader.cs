// Windows x64 / .NET Framework 4.8。只读 3DM；不启动 Rhino，也不执行模型中的脚本。
// 所有持久数据都经 RWAS0001 进入宿主。这里的索引只在本次格式转换期间存在。
using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text;
using System.Web.Script.Serialization;
using Rhino;
using Rhino.DocObjects;
using Rhino.FileIO;
using Rhino.Geometry;
using Path = System.IO.Path;

internal sealed class Reader
{
    private sealed class Node
    {
        public string name;
        public double[] matrix;
        public int? mesh;
        public List<int> children = new List<int>();
    }

    private sealed class Batch
    {
        public int Material;
        public Mesh Shape;
    }

    private readonly File3dm model;
    private readonly string folder, scratch;
    private readonly double metres;
    private readonly List<Node> nodes = new List<Node>();
    private readonly List<Batch> meshes = new List<Batch>();
    private readonly List<object> materials = new List<object>();
    private readonly List<byte[]> images = new List<byte[]>();
    private readonly Dictionary<Guid, File3dmObject> objects;
    private readonly Dictionary<Guid, InstanceDefinitionGeometry> definitions;
    private readonly Dictionary<Guid, Layer> layers;
    private readonly Dictionary<Guid, int> layerRows = new Dictionary<Guid, int>();
    private readonly Dictionary<Tuple<Guid, int>, int> instances = new Dictionary<Tuple<Guid, int>, int>();
    private readonly Dictionary<Tuple<int, int>, int> palette = new Dictionary<Tuple<int, int>, int>();
    private readonly Dictionary<string, int> pictures = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<Guid> expanding = new HashSet<Guid>();
    private readonly List<File3dmEmbeddedFile> embedded = new List<File3dmEmbeddedFile>();
    private int missingImages;

    private Reader(File3dm file, string path, string temp)
    {
        model = file;
        folder = Path.GetDirectoryName(Path.GetFullPath(path));
        scratch = temp;
        var units = file.Settings.ModelUnitSystem;
        metres = units == UnitSystem.None ? 1 : RhinoMath.UnitScale(units, UnitSystem.Meters);
        if (!(metres > 0) || Double.IsInfinity(metres) || units == UnitSystem.CustomUnits)
            throw new InvalidDataException("请先将 3DM 转为标准长度单位");
        objects = file.Objects.ToDictionary(o => o.Attributes.ObjectId);
        definitions = file.AllInstanceDefinitions.ToDictionary(d => d.Id);
        layers = file.AllLayers.ToDictionary(l => l.Id);
        foreach (var e in file.EmbeddedFiles) embedded.Add(e);
        Add(-1, Path.GetFileNameWithoutExtension(path), Transform.Identity, null);
    }

    // 顶点一次转到米制 Y 向上坐标。每层块矩阵作同一基变换 C·M·C⁻¹，平移只换算一次。
    private int Add(int parent, string name, Transform x, int? mesh)
    {
        if (!x.IsValid || x.M30 != 0 || x.M31 != 0 || x.M32 != 0 || x.M33 != 1)
            throw new InvalidDataException("3DM 块含无效的仿射变换");
        var index = nodes.Count;
        nodes.Add(new Node { name = name, mesh = mesh, matrix = new double[] {
            x.M00, x.M20, -x.M10, 0, x.M02, x.M22, -x.M12, 0,
            -x.M01, -x.M21, x.M11, 0, x.M03 * metres, x.M23 * metres, -x.M13 * metres, 1
        }});
        if (parent >= 0) nodes[parent].children.Add(index);
        return index;
    }

    // 从叶图层向上检查，父层关闭时即使子层标为可见也不导入。
    private int LayerRow(Layer layer, bool create)
    {
        var path = new Stack<Layer>();
        int row = 0;
        while (layer != null)
        {
            if (!layer.IsVisible) return -1;
            if (layerRows.TryGetValue(layer.Id, out row)) break;
            if (path.Count >= layers.Count) throw new InvalidDataException("3DM 图层存在循环引用");
            path.Push(layer);
            if (layer.ParentLayerId == Guid.Empty) break;
            if (!layers.TryGetValue(layer.ParentLayerId, out layer))
                throw new InvalidDataException("3DM 图层缺少父级");
        }
        if (create) foreach (var item in path)
        {
            row = Add(row, item.Name, Transform.Identity, null);
            layerRows.Add(item.Id, row);
        }
        return row;
    }

    private static string Leaf(string path)
    {
        return (path ?? "").Replace((char)92, (char)47).Split((char)47).Last();
    }

    // 绝不按照模型提供的绝对路径或网络路径读文件。内嵌文件最多按唯一同名回退；
    // 外部纹理只允许模型目录下的图像文件，并逐级排除父目录、盘符和重解析点。
    private string LocalImage(string name)
    {
        if (String.IsNullOrWhiteSpace(name) || name.IndexOfAny(Path.GetInvalidPathChars()) >= 0) return null;
        string relative = name.Replace((char)92, (char)47);
        if (relative.StartsWith("/") || relative.Contains(":")) relative = Leaf(relative);
        var ext = Path.GetExtension(relative).ToLowerInvariant();
        if (!new[]{".png", ".jpg", ".jpeg", ".bmp", ".tga", ".tif", ".tiff", ".webp"}.Contains(ext)) return null;
        string file = folder;
        foreach (string part in relative.Split((char)47))
        {
            if (part == ".") continue;
            if (part.Length == 0 || part.EndsWith(".") || part.EndsWith(" ") || part.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) return null;
            file = Path.Combine(file, part);
            if (!File.Exists(file) && !Directory.Exists(file)) return null;
            if ((File.GetAttributes(file) & FileAttributes.ReparsePoint) != 0) return null;
        }
        return File.Exists(file) ? file : null;
    }

    private int? ImageIndex(Texture texture)
    {
        if (texture == null || !texture.Enabled || String.IsNullOrWhiteSpace(texture.FileName)) return null;
        var name = texture.FileName;
        var match = embedded.FirstOrDefault(e => String.Equals(e.Filename, name, StringComparison.OrdinalIgnoreCase));
        if (match == null)
        {
            var candidates = embedded.Where(e => String.Equals(Leaf(e.Filename), Leaf(name), StringComparison.OrdinalIgnoreCase)).Take(2).ToArray();
            if (candidates.Length == 1) match = candidates[0];
        }
        string key = match != null ? "embedded:" + match.Filename : LocalImage(name);
        if (key == null) { missingImages++; return null; }
        int index;
        if (pictures.TryGetValue(key, out index)) return index;
        string path = key;
        if (match != null)
        {
            path = Path.Combine(scratch, Guid.NewGuid().ToString("N") + ".bin");
            if (!match.SaveToFile(path)) throw new InvalidDataException("3DM 内嵌纹理提取失败");
        }
        index = images.Count;
        images.Add(File.ReadAllBytes(path));
        pictures.Add(key, index);
        return index;
    }

    private static double Linear(byte channel)
    {
        double x = channel / 255.0;
        return x <= 0.04045 ? x / 12.92 : Math.Pow((x + 0.055) / 1.055, 2.4);
    }

    private int MaterialSlot(int source, Color fallback)
    {
        var key = Tuple.Create(source, source < 0 ? fallback.ToArgb() : 0);
        int slot;
        if (palette.TryGetValue(key, out slot)) return slot;
        var material = source < 0 ? null : model.AllMaterials.FindIndex(source);
        var c = material == null ? fallback : material.DiffuseColor;
        var alpha = material == null ? 1.0 : 1.0 - material.Transparency;
        var bitmap = material == null ? null : material.GetBitmapTexture();
        slot = materials.Count;
        var name = material == null ? null : material.Name;
        materials.Add(new { name = String.IsNullOrWhiteSpace(name) ? "材质 " + (slot + 1) : name,
            color = new[]{Linear(c.R),Linear(c.G),Linear(c.B),alpha}, @double = true, image = ImageIndex(bitmap) });
        palette.Add(key, slot);
        return slot;
    }

    private Mesh RenderMesh(GeometryBase geometry)
    {
        var direct = geometry as Mesh;
        if (direct != null) return direct;
        var solid = geometry as Brep;
        if (solid != null)
        {
            // 文件带的网格已经按最终面定向，不再根据曲面参数方向二次翻面。
            var parts = new List<Mesh>(solid.Faces.Count);
            foreach (var face in solid.Faces)
            {
                var part = face.GetMesh(MeshType.Render);
                // 缺一面就按整件求值，以免相邻面的共享边出现两套采样。
                if (part == null || part.Faces.Count == 0 || part.Vertices.Count == 0)
                    return Mesher.Generate(solid,model.Settings.ModelAbsoluteTolerance);
                parts.Add(part);
            }
            var joined = new Mesh();
            joined.Append(parts);
            return joined;
        }
        var extrusion = geometry as Extrusion;
        if (extrusion != null)
        {
            var cached = extrusion.GetMesh(MeshType.Render);
            if (cached != null && cached.Faces.Count != 0 && cached.Vertices.Count != 0) return cached;
            using (var brep = extrusion.ToBrep(true)) return Mesher.Generate(brep,model.Settings.ModelAbsoluteTolerance);
        }
        var surface = geometry as Surface;
        if (surface != null)
        {
            using (var brep = surface.ToBrep()) return Mesher.Generate(brep,model.Settings.ModelAbsoluteTolerance);
        }
        var subd = geometry as SubD;
        if (subd == null) throw new InvalidDataException("不支持的几何类型：" + geometry.ObjectType);
        // 细分原件的副本，避免块的下一处引用再次细分同一对象。
        using (var copy = (SubD)subd.Duplicate())
        {
            int levels = copy.Faces.Count < 4096 ? 3 : copy.Faces.Count < 65536 ? 2 : 1;
            if (!copy.Subdivide(levels)) throw new InvalidDataException("SubD 细分失败");
            return Mesh.CreateFromSubDControlNetWithTextureCoordinates(copy);
        }
    }

    private void Visit(File3dmObject item, int parent, int inherited, Color inheritedColor)
    {
        var a = item.Attributes;
        if (!a.Visible || a.Space == ActiveSpace.PageSpace) return;
        var shape = item.Geometry;
        var block = shape as InstanceReferenceGeometry;
        // 关闭的父图层也会隐藏不支持的曲面。不要因隐藏对象报错，或为注释创建空图层。
        bool surface = shape is Surface || shape is SubD;
        if (block == null && !(shape is Mesh || shape is Brep || shape is Extrusion || surface)) return;
        var layer = model.AllLayers.FindIndex(a.LayerIndex);
        var row = LayerRow(layer, parent < 0);
        if (row < 0) return;
        if (parent < 0) parent = row;
        int material = a.MaterialSource == ObjectMaterialSource.MaterialFromObject ? a.MaterialIndex :
            a.MaterialSource == ObjectMaterialSource.MaterialFromParent ? inherited :
            layer == null ? -1 : layer.RenderMaterialIndex;
        var color = a.ColorSource == ObjectColorSource.ColorFromObject ? a.ObjectColor :
            a.ColorSource == ObjectColorSource.ColorFromParent ? inheritedColor :
            layer == null ? Color.LightGray : layer.Color;
        var label = a.Name;
        if (block != null)
        {
            InstanceDefinitionGeometry def;
            if (!definitions.TryGetValue(block.ParentIdefId, out def)) throw new InvalidDataException("缺少 3DM 块定义");
            if (expanding.Count >= 256 || !expanding.Add(def.Id)) throw new InvalidDataException("3DM 块嵌套过深或循环引用");
            row = Add(parent, String.IsNullOrWhiteSpace(label) ? def.Name : label, block.Xform, null);
            foreach (var id in def.GetObjectIds())
            {
                File3dmObject child;
                if (!objects.TryGetValue(id, out child)) throw new InvalidDataException("3DM 块成员缺失");
                Visit(child, row, material, color);
            }
            expanding.Remove(def.Id);
            return;
        }
        int slot = MaterialSlot(material, color);
        var key = Tuple.Create(a.ObjectId, slot);
        int index;
        if (!instances.TryGetValue(key, out index))
        {
            Mesh mesh;
            try
            {
                mesh = RenderMesh(shape);
                if (mesh == null || mesh.Faces.Count == 0 || mesh.Vertices.Count == 0)
                    throw new InvalidDataException("对象没有可显示的三角面");
            }
            catch (Exception e)
            {
                throw new InvalidDataException("3DM " + shape.ObjectType + "「" + (label ?? "") + "」" + a.ObjectId + "：" + e.Message,e);
            }
            if (mesh.Normals.Count != mesh.Vertices.Count)
            {
                mesh = mesh.DuplicateMesh();
                if (!mesh.Normals.ComputeNormals()) throw new InvalidDataException("3DM 网格无法生成法线");
            }
            index = meshes.Count;
            instances.Add(key, index);
            meshes.Add(new Batch { Material = slot, Shape = mesh });
        }
        Add(parent, String.IsNullOrWhiteSpace(label) ? shape.ObjectType + " " + (index + 1) : label, Transform.Identity, index);
    }

    private static void Blob(BinaryWriter output, byte[] data)
    {
        output.Write(data.LongLength);
        output.Write(data);
    }

    private void WriteMesh(BinaryWriter writer, Batch batch)
    {
        var mesh = batch.Shape;
        int count = mesh.Vertices.Count;
        writer.Write(1); // 一个对象一份网格，块实例按对象和有效材质共享。
        writer.Write(batch.Material);
        writer.Write(count);
        writer.Write(checked(3 * (mesh.Faces.Count + mesh.Faces.QuadCount)));
        for (int i = 0; i < count; ++i)
        {
            var p = mesh.Vertices.Point3dAt(i);
            writer.Write((float)(p.X * metres)); writer.Write((float)(p.Z * metres)); writer.Write((float)(-p.Y * metres));
        }
        for (int i = 0; i < count; ++i)
        {
            var n = mesh.Normals[i];
            writer.Write(n.X); writer.Write(n.Z); writer.Write(-n.Y);
        }
        bool mapped = mesh.TextureCoordinates.Count == count;
        for (int i = 0; i < count; ++i)
        {
            if (mapped)
            {
                var uv = mesh.TextureCoordinates[i];
                // 未指定纹理映射的 SubD 控制网会返回等长的 NaN 坐标，按缺失 UV 写入。
                // 不丢掉同一网格上其他已有效映射的顶点，也不放宽位置、法线检查。
                if (uv.IsValid) { writer.Write(uv.X); writer.Write(1f - uv.Y); }
                else writer.Write(0L);
            }
            else writer.Write(0L);
        }
        foreach (var f in mesh.Faces)
        {
            writer.Write(f.A); writer.Write(f.B); writer.Write(f.C);
            if (f.IsQuad) { writer.Write(f.A); writer.Write(f.C); writer.Write(f.D); }
        }
    }

    private void Export()
    {
        foreach (var item in model.Objects)
            if (!item.Attributes.IsInstanceDefinitionObject) Visit(item, -1, -1, Color.LightGray);
        if (meshes.Count == 0) throw new InvalidDataException("3DM 中没有可见的曲面、挤出体、细分体或网格");
        if (missingImages != 0) Console.Error.WriteLine("有 {0} 个贴图引用无法解析，使用材质底色。请嵌入贴图或放在模型旁。", missingImages);
        var json = new JavaScriptSerializer { MaxJsonLength = Int32.MaxValue };
        var header = new { nodes = nodes, materials = materials, images = images.Count, meshes = meshes.Count };
        using (var writer = new BinaryWriter(new BufferedStream(Console.OpenStandardOutput(), 1 << 20)))
        {
            writer.Write(Encoding.ASCII.GetBytes("RWAS0001"));
            Blob(writer, Encoding.UTF8.GetBytes(json.Serialize(header)));
            foreach (var batch in meshes) WriteMesh(writer, batch);
            foreach (var bytes in images) Blob(writer, bytes);
        }
    }

    // Rust 会把映射盘规范化为扩展 UNC；旧版 .NET 的 File.Exists 拒绝这种前缀。
    // 只去掉系统路径的扩展标记，不经本机盘符猜测或复制原件。
    private static string FrameworkPath(string path)
    {
        const string unc = @"\\?\UNC\";
        const string drive = @"\\?\";
        if (path.StartsWith(unc, StringComparison.OrdinalIgnoreCase)) return @"\\" + path.Substring(unc.Length);
        if (path.StartsWith(drive, StringComparison.Ordinal) && path.Length >= 7 && path[5] == (char)58) return path.Substring(drive.Length);
        return path;
    }

    public static int Main(string[] args)
    {
        try
        {
            Console.OutputEncoding = new UTF8Encoding(false);
            if (args.Length != 2) throw new ArgumentException("需要 3DM 输入路径和临时目录");
            var source = FrameworkPath(args[0]);
            using (var model = File3dm.Read(source))
            {
                if (model == null) throw new InvalidDataException("无法读取 Rhino 3DM 文件");
                new Reader(model, source, FrameworkPath(args[1])).Export();
            }
            return 0;
        }
        catch (Exception e)
        {
            Console.Error.WriteLine(e.Message);
            return 1;
        }
    }
}
