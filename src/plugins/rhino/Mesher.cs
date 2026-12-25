// 直接在参数域内剖分修剪面。空间共边由 BrepEdge 唯一采样，纹理与法线按各面保留。
// 仅用于缺少完整显示网格的对象；不要求 Rhino、RhinoCommon 或本地建模服务。
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using Rhino.Geometry;

internal sealed class Mesher
{
    [DllImport("rayweft_regions.dll", CallingConvention=CallingConvention.Cdecl, ExactSpelling=true)]
    private static extern int rayweft_triangulate([In] double[] xy, int count, [In] int[] rings, int ringCount, [Out] int[] faces, int capacity);

    private readonly double tolerance;
    private readonly Mesh mesh = new Mesh();
    private readonly Dictionary<int, List<Sample>> edges = new Dictionary<int, List<Sample>>();

    private Mesher(double modelTolerance)
    {
        tolerance = modelTolerance > 0 ? modelTolerance : 0;
        mesh.Vertices.UseDoublePrecisionVertices = true;
    }

    public static Mesh Generate(Brep solid, double modelTolerance)
    {
        if (solid == null || solid.Faces.Count == 0) throw new InvalidDataException("没有可求值的曲面");
        var builder = new Mesher(modelTolerance);
        foreach (var face in solid.Faces)
        {
            try { builder.Face(face); }
            catch (Exception e) { throw new InvalidDataException("第 " + (face.FaceIndex+1) + " 个面：" + e.Message, e); }
        }
        return builder.mesh;
    }

    // 太大的文件公差不能抹掉小孔；过细的制造公差也不要求显示网格达到加工精度。
    private double Error(double length)
    {
        if (!(length > 0) || Double.IsInfinity(length)) throw new InvalidDataException("无效的几何范围");
        return Math.Max(length * 0.0002, Math.Min(tolerance, length * 0.001));
    }

    private struct Sample
    {
        public double T;
        public Point3d P;
        public Sample(double t, Point3d p) { T = t; P = p; }
    }

    private static Point3d Lerp(Point3d a, Point3d b, double s)
    {
        return a + s * (b-a);
    }

    // 分段检查四分点，避免 S 形段在中点处恰好穿过弦。每个结区间单独开始，保留折角。
    private static void Segment(List<Sample> points, Func<double,Point3d> at, Sample a, Sample b, double eps, int level)
    {
        var m = new Sample((a.T + b.T)*0.5, at((a.T + b.T)*0.5));
        if (!m.P.IsValid) throw new InvalidDataException("曲线采样无效");
        if (m.P.DistanceTo(Lerp(a.P,b.P,0.5)) > eps ||
            at((a.T + m.T)*0.5).DistanceTo(Lerp(a.P,b.P,0.25)) > eps ||
            at((m.T + b.T)*0.5).DistanceTo(Lerp(a.P,b.P,0.75)) > eps)
        {
            if (level >= 24 || points.Count >= 1000000) throw new InvalidDataException("边界细分未收敛");
            Segment(points,at,a,m,eps,level+1);
            Segment(points,at,m,b,eps,level+1);
        }
        else points.Add(b);
    }

    private static List<Sample> Trace(Curve curve, Func<double,Point3d> at, double eps)
    {
        var points = new List<Sample>();
        var domain = curve.Domain;
        points.Add(new Sample(domain.T0,at(domain.T0)));
        int spans = curve.SpanCount;
        for (int i=0; i<spans; ++i)
        {
            double t = i+1 == spans ? domain.T1 : curve.SpanDomain(i).T1;
            var previous = points[points.Count-1];
            if (t > previous.T) Segment(points,at,previous,new Sample(t,at(t)),eps,0);
        }
        if (points.Count < 2) throw new InvalidDataException("修剪边没有有效参数区间");
        return points;
    }

    // 两侧的 UV 修剪线和三维边可以有完全不同的参数化。先用同向归一参数；
    // 不一致时沿本面修剪迹线定位弧长区间，再在局部区间最小化三维残差。
    private sealed class TrimMap
    {
        private readonly BrepFace face;
        private readonly BrepTrim trim;
        private readonly double eps;
        private List<Sample> table;
        private double[] distances;

        public TrimMap(BrepFace f, BrepTrim t, double error) { face=f; trim=t; eps=error; }
        private Point3d Evaluate(double t)
        {
            var q = trim.PointAt(t);
            return face.PointAt(q.X,q.Y);
        }

        public Point3d Parameter(double s, double arc, Point3d p)
        {
            var t = trim.Domain.ParameterAt(s);
            if (Evaluate(t).DistanceTo(p) <= eps * 0.01) return trim.PointAt(t);
            if (table == null)
            {
                table = Trace(trim,Evaluate,eps);
                distances = Lengths(table);
            }
            int i = Array.BinarySearch(distances,arc);
            if (i < 0) i = ~i;
            double lo = table[Math.Max(0,i-2)].T;
            double hi = table[Math.Min(table.Count-1,i+1)].T;
            for (int k=0; k<40; ++k)
            {
                double a = lo + (hi-lo)/3, b = hi - (hi-lo)/3;
                if (Evaluate(a).DistanceToSquared(p) < Evaluate(b).DistanceToSquared(p)) hi=b; else lo=a;
            }
            return trim.PointAt((lo+hi)*0.5);
        }
    }

    private static double[] Lengths(List<Sample> points)
    {
        var lengths = new double[points.Count];
        for (int i=1; i<points.Count; ++i)
            lengths[i] = lengths[i-1] + points[i-1].P.DistanceTo(points[i].P);
        double total = lengths[lengths.Length-1];
        if (!(total > 0)) throw new InvalidDataException("三维边退化为一点");
        for (int i=1; i<lengths.Length; ++i) lengths[i] /= total;
        return lengths;
    }

    private struct Vertex
    {
        public Point3d UV, Position;
        public Vertex(Point3d uv, Point3d position)
        {
            if (!uv.IsValid || !position.IsValid) throw new InvalidDataException("无效的曲面坐标");
            UV = uv; Position = position;
        }
    }

    // 每条边只加入起点和内部采样。终点由下一条边提供，避免重复闭合点形成零长边。
    private void Boundary(BrepFace face, BrepTrim trim, List<Vertex> vertices)
    {
        var edge = trim.Edge;
        if (edge == null)
        {
            if (trim.TrimType != BrepTrimType.Singular) throw new InvalidDataException("修剪线缺少三维边");
            vertices.Add(new Vertex(trim.PointAtStart,trim.StartVertex.Location));
            return;
        }
        List<Sample> path;
        if (!edges.TryGetValue(edge.EdgeIndex,out path))
        {
            var error = Error(edge.GetBoundingBox(false).Diagonal.Length);
            path = Trace(edge,edge.PointAt,error);
            path[0] = new Sample(edge.Domain.T0,edge.StartVertex.Location);
            path[path.Count-1] = new Sample(edge.Domain.T1,edge.EndVertex.Location);
            edges.Add(edge.EdgeIndex,path);
        }
        bool reverse = trim.IsReversed();
        vertices.Add(new Vertex(trim.PointAtStart,path[reverse ? path.Count-1 : 0].P));
        if (path.Count <= 2) return;
        var dist = Lengths(path);
        var map = new TrimMap(face,trim,Error(edge.GetBoundingBox(false).Diagonal.Length));
        for (int i=1; i+1<path.Count; ++i)
        {
            int index = reverse ? path.Count-1-i : i;
            var sample = path[index];
            double s = edge.Domain.NormalizedParameterAt(sample.T);
            var uv = map.Parameter(reverse ? 1-s : s,reverse ? 1-dist[index] : dist[index],sample.P);
            vertices.Add(new Vertex(uv,sample.P));
        }
    }

    // 沿两个方向的结区间探测曲率。在平直方向不增加密度；闭合面或极点
    // 单靠外圈可能只有一条经线，此时必须从内部等参线取得真正的曲率。
    private static SortedSet<double> Grid(BrepFace f, int axis, double eps)
    {
        var knots = f.GetSpanVector(axis);
        var cross = f.Domain(1-axis);
        var output = new SortedSet<double>();
        for (int i=0; i<=4; ++i)
        {
            double v = cross.ParameterAt(i*0.25);
            Func<double,Point3d> at = t => axis == 0 ? f.PointAt(t,v) : f.PointAt(v,t);
            var row = new List<Sample>();
            row.Add(new Sample(knots[0],at(knots[0])));
            for (int j=1; j<knots.Length; ++j)
            {
                double t = knots[j];
                Segment(row,at,row[row.Count-1],new Sample(t,at(t)),eps,0);
            }
            foreach (var p in row) output.Add(p.T);
        }
        return output;
    }

    // 在剪裁域内加入网格点，贴边点不拆分空间共边。边界外不发射三角形。
    private static void Seed(BrepFace face, List<Vertex> vertices, List<int> sizes, double eps)
    {
        var us = Grid(face,0,eps);
        var vs = Grid(face,1,eps);
        // 即使只有一个结区间，面心也可能隆起（如四边均直的补片）。
        if (us.Count <= 2) us.Add(face.Domain(0).Mid);
        if (vs.Count <= 2) vs.Add(face.Domain(1).Mid);
        int boundary = vertices.Count;
        var crossings = new List<double>();
        foreach (var v in vs)
        {
            if (v <= vs.Min || v >= vs.Max) continue;
            crossings.Clear();
            int first = 0;
            foreach (int size in sizes)
            {
                int prev = first+size-1;
                for (int i=first; i<first+size; ++i)
                {
                    var a = vertices[prev].UV; var b = vertices[i].UV;
                    if ((a.Y > v) != (b.Y > v)) crossings.Add(a.X+(v-a.Y)*(b.X-a.X)/(b.Y-a.Y));
                    prev = i;
                }
                first += size;
            }
            crossings.Sort();
            double margin = (us.Max-us.Min)*1e-10;
            for (int k=0; k+1<crossings.Count; k+=2)
            {
                double lo = crossings[k]+margin, hi = crossings[k+1]-margin;
                if (hi <= lo) continue;
                foreach (double u in us.GetViewBetween(lo,hi))
                {
                    if (vertices.Count-boundary >= 2000000) throw new InvalidDataException("单面内部采样超出预算");
                    vertices.Add(new Vertex(new Point3d(u,v,0),face.PointAt(u,v)));
                }
            }
        }
    }

    private static long Pair(int i,int j)
    {
        return ((long)Math.Min(i,j) << 32) | (uint)Math.Max(i,j);
    }

    private static int[] Triangulate(List<Vertex> vertices, int[] rings)
    {
        int count = vertices.Count;
        double[] xy = new double[checked(2*count)];
        for (int i=0; i<count; ++i)
        {
            xy[2*i] = vertices[i].UV.X;
            xy[2*i+1] = vertices[i].UV.Y;
        }
        // 欧拉公式：平面直线图的三角形数小于两倍顶点数。
        int[] faces = new int[checked(count*6)];
        int n = rayweft_triangulate(xy,count,rings,rings.Length,faces,faces.Length);
        if (n <= 0) throw new InvalidDataException("修剪环无法构成有效的实区（" + n + "）");
        Array.Resize(ref faces,n);
        return faces;
    }

    // 用面内三角形的弦高再检查偏心隆起、狭长修剪域和扭曲的双线性面。
    // 只新增内边中点，两侧共用同一点，并重建约束剖分，绝不撕开邻面。
    private static int[] Refine(BrepFace face, List<Vertex> vertices, int[] sizes, double error)
    {
        var boundary = new HashSet<long>();
        int first = 0;
        foreach (var count in sizes)
        {
            for (int i=0; i<count; ++i) boundary.Add(Pair(first+i,first+(i+1)%count));
            first += count;
        }
        int[] faces = Triangulate(vertices,sizes);
        for (int pass=0; pass<9; ++pass)
        {
            var tested = new HashSet<long>(boundary);
            int before = vertices.Count;
            for (int i=0; i<faces.Length; i+=3)
            {
                for (int k=0; k<3; ++k)
                {
                    int a = faces[i+k], b = faces[i+(k+1)%3];
                    if (!tested.Add(Pair(a,b))) continue;
                    var x = vertices[a]; var y = vertices[b];
                    var uv = Lerp(x.UV,y.UV,0.5);
                    var p = face.PointAt(uv.X,uv.Y);
                    if (p.DistanceTo(Lerp(x.Position,y.Position,0.5)) > error)
                        vertices.Add(new Vertex(uv,p));
                }
            }
            if (vertices.Count == before) break;
            if (vertices.Count > 2000000) throw new InvalidDataException("单面细分超出预算");
            faces = Triangulate(vertices,sizes);
        }
        return faces;
    }

    private void Face(BrepFace face)
    {
        var vertices = new List<Vertex>();
        var sizes = new List<int>();
        foreach (var loop in face.Loops)
        {
            if (loop.LoopType != BrepLoopType.Outer && loop.LoopType != BrepLoopType.Inner) continue;
            int start = vertices.Count;
            foreach (var trim in loop.Trims) Boundary(face,trim,vertices);
            sizes.Add(vertices.Count-start);
        }
        if (sizes.Count == 0) throw new InvalidDataException("曲面没有修剪外环");
        int[] triangles;
        if (face.IsPlanar()) triangles = Triangulate(vertices,sizes.ToArray());
        else
        {
            double eps = Error(face.GetBoundingBox(false).Diagonal.Length);
            Seed(face,vertices,sizes,eps);
            triangles = Refine(face,vertices,sizes.ToArray(),eps);
        }
        int startFace = mesh.Faces.Count;
        var u = face.Domain(0); var v = face.Domain(1);
        bool reverse = face.OrientationIsReversed;
        int[] indices = new int[vertices.Count];
        for (int i=0; i<triangles.Length; i+=3)
        {
            int a = triangles[i], b = triangles[i+(reverse ? 2 : 1)], c = triangles[i+(reverse ? 1 : 2)];
            var p = vertices[a].Position;
            var normal = Vector3d.CrossProduct(vertices[b].Position-p,vertices[c].Position-p);
            // 奇点在参数域中是一条边，在空间中只有一个点；只丢弃零面积三角形。
            if (!normal.Unitize()) continue;
            for (int k=0; k<3; ++k)
            {
                int j = triangles[i+k];
                if (indices[j] != 0) continue;
                var vertex = vertices[j];
                var uv = vertex.UV;
                // BrepFace.NormalAt 已包含反面标志。只有参数域的三角形需要翻转一次。
                var n = face.NormalAt(uv.X,uv.Y);
                if (!n.IsValid || !n.Unitize()) n = normal;
                indices[j] = mesh.Vertices.Add(vertex.Position)+1;
                mesh.Normals.Add(n);
                mesh.TextureCoordinates.Add(u.NormalizedParameterAt(uv.X),v.NormalizedParameterAt(uv.Y));
            }
            mesh.Faces.AddFace(indices[a]-1,indices[b]-1,indices[c]-1);
        }
        if (mesh.Faces.Count == startFace) throw new InvalidDataException("曲面仅有退化三角形");
    }
}
