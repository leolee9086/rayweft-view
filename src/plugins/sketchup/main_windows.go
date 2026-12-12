//go:build windows && amd64

// rayweft-skp reads one model using the locally installed SketchUp C API.
// The SDK is not redistributed. Each invocation owns its SDK state and temp files.
package main

import (
	"github.com/leolee9086/rayweft-view/plugins/sketchup/shm"

	"encoding/binary"
	"encoding/json"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"sort"
	"strings"
	"syscall"
	"time"
)

type obj = map[string]any
type ref = uintptr
type vec [3]float64
type matrix [16]float64

type sdk struct {
	dll   *syscall.DLL
	procs map[string]*syscall.Proc
}

// Pin all Go output buffers for the duration of the Windows ABI call. SU*Ref
// structs contain exactly one pointer on x64; size_t is also pointer-sized.
func (s *sdk) call(name string, args ...any) uintptr {
	p := s.procs[name]
	if p == nil {
		var err error
		p, err = s.dll.FindProc(name)
		must(err)
		s.procs[name] = p
	}
	var pins runtime.Pinner
	defer pins.Unpin()
	values := make([]uintptr, len(args))
	for i, arg := range args {
		v := reflect.ValueOf(arg)
		switch v.Kind() {
		case reflect.Pointer:
			pins.Pin(arg)
			values[i] = v.Pointer()
		case reflect.Uintptr, reflect.Uint64, reflect.Uint32, reflect.Uint:
			values[i] = uintptr(v.Uint())
		case reflect.Int:
			values[i] = uintptr(v.Int())
		default:
			panic(fmt.Errorf("unsupported SDK argument %T", arg))
		}
	}
	result, _, _ := p.Call(values...)
	runtime.KeepAlive(args)
	return result
}
func (s *sdk) check(name string, args ...any) {
	if code := s.call(name, args...); code != 0 {
		panic(fmt.Errorf("%s failed (SketchUp code %d)", name, code))
	}
}
func (s *sdk) text(name string, r ref) string {
	var str ref
	s.check("SUStringCreate", &str)
	defer s.call("SUStringRelease", &str)
	if s.call(name, r, &str) != 0 {
		return ""
	}
	var n uintptr
	s.check("SUStringGetUTF8Length", str, &n)
	if n > 1<<20 {
		panic(fmt.Errorf("SDK string exceeds limit"))
	}
	data := make([]byte, n+1)
	s.check("SUStringGetUTF8", str, len(data), &data[0], &n)
	return strings.TrimRight(string(data), "\x00")
}
func cstr(value string) *byte { p, err := syscall.BytePtrFromString(value); must(err); return p }
func must(err error) {
	if err != nil {
		panic(err)
	}
}
func identity() matrix { return matrix{1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1} }

func findSDK() string {
	if explicit := os.Getenv("SKETCHUP_API_DLL"); explicit != "" {
		return explicit
	}
	dirs, _ := filepath.Glob(filepath.Join(os.Getenv("ProgramFiles"), "SketchUp", "SketchUp *", "SketchUpAPI.dll"))
	sort.Sort(sort.Reverse(sort.StringSlice(dirs)))
	if len(dirs) == 0 {
		panic(fmt.Errorf("SketchUp reader not found; install SketchUp or set SKETCHUP_API_DLL to a licensed SDK DLL"))
	}
	return dirs[0]
}
func main() {
	defer func() {
		if err := recover(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
	}()
	runtime.LockOSThread()
	started := time.Now()
	if len(os.Args) != 3 {
		panic(fmt.Errorf("usage: rayweft-skp input.skp output.glb"))
	}
	updates, channelErr := shm.Connect()
	if channelErr != nil {
		fmt.Fprintln(os.Stderr, "Cordis:", channelErr)
	}
	defer updates.Close()
	updates.Publish(1)
	dllPath, err := filepath.Abs(findSDK())
	must(err)
	// LOAD_WITH_ALTERED_SEARCH_PATH resolves SDK dependencies beside the SDK DLL,
	// without changing the application-wide DLL directory or copying licensed files.
	loader := syscall.NewLazyDLL("kernel32.dll").NewProc("LoadLibraryExW")
	wide, err := syscall.UTF16PtrFromString(dllPath)
	must(err)
	var pin runtime.Pinner
	pin.Pin(wide)
	handle, _, loadErr := loader.Call(reflect.ValueOf(wide).Pointer(), 0, 8)
	pin.Unpin()
	if handle == 0 {
		panic(fmt.Errorf("load SketchUp reader: %w", loadErr))
	}
	api := &sdk{dll: &syscall.DLL{Name: dllPath, Handle: syscall.Handle(handle)}, procs: map[string]*syscall.Proc{}}
	defer api.dll.Release()
	api.call("SUInitialize")
	defer api.call("SUTerminate")
	var model ref
	var status int32
	code := api.call("SUModelCreateFromFileWithStatus", &model, cstr(os.Args[1]), &status)
	if model != 0 {
		defer api.call("SUModelRelease", &model)
	}
	if code != 0 {
		panic(fmt.Errorf("Cannot read SKP (SketchUp code %d): damaged, unsupported, or newer than the installed reader", code))
	}
	work, err := os.MkdirTemp(filepath.Dir(os.Args[2]), "skp-images-")
	must(err)
	defer os.RemoveAll(work)
	e := &exporter{s: api, work: work, materialCache: map[materialKey]int{}, textureCache: map[ref]int{}, meshCache: map[meshKey]int{}, stack: map[ref]bool{}, warnings: map[string]bool{}}
	if status != 0 {
		e.warn("The installed SketchUp reader reported a newer model version; some data may be unavailable.")
	}
	loaded := time.Since(started)
	updates.Publish(2)
	var entities ref
	api.check("SUModelGetEntities", model, &entities)
	name := api.text("SUModelGetName", model)
	if name == "" {
		name = strings.TrimSuffix(filepath.Base(os.Args[1]), filepath.Ext(os.Args[1]))
	}
	// SketchUp uses inches, right-handed Z-up. glTF uses meters, Y-up.
	root := e.walk(entities, 0, name, matrix{.0254, 0, 0, 0, 0, 0, -.0254, 0, 0, .0254, 0, 0, 0, 0, 0, 1}, 0)
	if e.triangles == 0 {
		panic(fmt.Errorf("SKP has no visible triangulated faces (empty, hidden-only, or line-only model)"))
	}
	e.warn("SketchUp edges, annotations, scenes, section cuts, and procedural/render-plugin materials are not imported.")
	warnings := make([]string, 0, len(e.warnings))
	for w := range e.warnings {
		warnings = append(warnings, w)
	}
	sort.Strings(warnings)
	doc := obj{"asset": obj{"version": "2.0", "generator": "Rayweft SketchUp Plugin"}, "scene": 0, "scenes": []obj{{"nodes": []int{root}}}, "nodes": e.nodes, "meshes": e.meshes, "materials": e.materials, "accessors": e.accessors, "bufferViews": e.views, "buffers": []obj{{"byteLength": len(e.bin)}}, "extras": obj{"sourceFormat": "skp", "warnings": warnings, "sourceTriangles": e.sourceTriangles}}
	if len(e.images) > 0 {
		doc["images"] = e.images
		doc["textures"] = e.textures
	}
	walked := time.Since(started)
	updates.Publish(3)
	writeGLB(os.Args[2], doc, e.bin)
	report, err := json.Marshal(obj{"sdk_ms": loaded.Milliseconds(), "geometry_ms": (walked - loaded - e.textureTime).Milliseconds(), "textures_ms": e.textureTime.Milliseconds(), "serialize_ms": (time.Since(started) - walked).Milliseconds(), "triangles": e.triangles, "sourceTriangles": e.sourceTriangles, "nodes": len(e.nodes), "meshes": len(e.meshes), "materials": len(e.materials), "textures": len(e.textures), "warnings": warnings})
	must(err)
	fmt.Println(string(report))
}

type materialKey struct {
	material ref
	double   bool
}
type meshKey struct{ entities, material ref }
type batch struct {
	pos, normals, uv []float32
	indices          []uint32
}

// 每个导入任务独占一套工作区。SDK 在绑定线程上串行写入，批次只持有复制后的数据。
func scratch[T any](buf *[]T, n int) []T {
	if cap(*buf) < n {
		*buf = make([]T, n)
	}
	return (*buf)[:n]
}

type exporter struct {
	positions, normals, coords                                   []vec
	faceIndices                                                  []uintptr
	scales                                                       map[ref][2]float64
	textureTime                                                  time.Duration
	s                                                            *sdk
	work                                                         string
	nodes, meshes, materials, images, textures, accessors, views []obj
	bin                                                          []byte
	materialCache                                                map[materialKey]int
	textureCache                                                 map[ref]int
	meshCache                                                    map[meshKey]int
	stack                                                        map[ref]bool
	warnings                                                     map[string]bool
	triangles, sourceTriangles                                   int
}

func (e *exporter) warn(w string) { e.warnings[w] = true }
func (e *exporter) list(entities ref, suffix string) []ref {
	var count uintptr
	e.s.check("SUEntitiesGetNum"+suffix, entities, &count)
	if count > math.MaxUint32 {
		panic(fmt.Errorf("entity count exceeds 32-bit indexing"))
	}
	if count == 0 {
		return nil
	}
	values := make([]ref, count)
	e.s.check("SUEntitiesGet"+suffix, entities, count, &values[0], &count)
	return values[:count]
}
func (e *exporter) visible(draw ref) bool {
	var hidden, visible byte
	e.s.check("SUDrawingElementGetHidden", draw, &hidden)
	if hidden != 0 {
		return false
	}
	var layer ref
	if e.s.call("SUDrawingElementGetLayer", draw, &layer) == 0 && layer != 0 {
		if e.s.call("SULayerGetVisibility", layer, &visible) == 0 && visible == 0 {
			return false
		}
	}
	return true
}
func (e *exporter) walk(entities, inherited ref, name string, transform matrix, depth int) int {
	if depth > 512 || e.stack[entities] {
		panic(fmt.Errorf("SKP cyclic or deeply nested hierarchy"))
	}
	e.stack[entities] = true
	defer delete(e.stack, entities)
	id := len(e.nodes)
	node := obj{"name": name, "matrix": transform}
	e.nodes = append(e.nodes, node)
	if mesh := e.mesh(entities, inherited, name); mesh >= 0 {
		node["mesh"] = mesh
	}
	children := []int{}
	for _, kind := range []string{"Groups", "Instances"} {
		for _, entity := range e.list(entities, kind) {
			prefix := "SUComponentInstance"
			if kind == "Groups" {
				prefix = "SUGroup"
			}
			draw := e.s.call(prefix+"ToDrawingElement", entity)
			if !e.visible(draw) {
				continue
			}
			material := inherited
			var own ref
			if e.s.call("SUDrawingElementGetMaterial", draw, &own) == 0 && own != 0 {
				material = own
			}
			childName := e.s.text(prefix+"GetName", entity)
			var contents ref
			var definition ref
			if kind == "Groups" {
				e.s.check("SUGroupGetEntities", entity, &contents)
			} else {
				e.s.check("SUComponentInstanceGetDefinition", entity, &definition)
				e.s.check("SUComponentDefinitionGetEntities", definition, &contents)
				if childName == "" {
					childName = e.s.text("SUComponentDefinitionGetName", definition)
				}
			}
			if childName == "" {
				childName = strings.TrimSuffix(kind, "s")
			}
			m := identity()
			e.s.check(prefix+"GetTransform", entity, &m)
			children = append(children, e.walk(contents, material, childName, m, depth+1))
		}
	}
	if len(children) > 0 {
		node["children"] = children
	}
	if len(e.list(entities, "Images")) > 0 {
		e.warn("Standalone SketchUp image entities are omitted; face material textures are imported.")
	}
	return id
}
func (e *exporter) mesh(entities, inherited ref, name string) int {
	key := meshKey{entities, inherited}
	if value, ok := e.meshCache[key]; ok {
		return value
	}
	batches := map[int]*batch{}
	for _, face := range e.list(entities, "Faces") {
		if !e.visible(e.s.call("SUFaceToDrawingElement", face)) {
			continue
		}
		e.face(face, inherited, batches)
	}
	if len(batches) == 0 {
		e.meshCache[key] = -1
		return -1
	}
	ids := make([]int, 0, len(batches))
	for id := range batches {
		ids = append(ids, id)
	}
	sort.Ints(ids)
	primitives := []obj{}
	for _, id := range ids {
		b := batches[id]
		primitives = append(primitives, obj{"attributes": obj{"POSITION": e.floats(b.pos, 3, true), "NORMAL": e.floats(b.normals, 3, false), "TEXCOORD_0": e.floats(b.uv, 2, false)}, "indices": e.indices(b.indices), "material": id})
	}
	index := len(e.meshes)
	e.meshes = append(e.meshes, obj{"name": name, "primitives": primitives})
	e.meshCache[key] = index
	return index
}
func (e *exporter) face(face, inherited ref, batches map[int]*batch) {
	var helper ref
	e.s.check("SUMeshHelperCreate", &helper, face)
	defer e.s.call("SUMeshHelperRelease", &helper)
	var count, triangles uintptr
	e.s.check("SUMeshHelperGetNumVertices", helper, &count)
	e.s.check("SUMeshHelperGetNumTriangles", helper, &triangles)
	if count == 0 || triangles == 0 {
		return
	}
	if count > math.MaxUint32 || triangles > math.MaxUint32/3 {
		panic(fmt.Errorf("face exceeds GLB index range"))
	}
	positions := scratch(&e.positions, int(count))
	normals := scratch(&e.normals, int(count))
	indices := scratch(&e.faceIndices, int(triangles*3))
	var written uintptr
	e.s.check("SUMeshHelperGetVertices", helper, count, &positions[0], &written)
	if written != uintptr(count) {
		panic(fmt.Errorf("incomplete SDK mesh attribute"))
	}
	e.s.check("SUMeshHelperGetNormals", helper, count, &normals[0], &written)
	if written != uintptr(count) {
		panic(fmt.Errorf("incomplete SDK mesh attribute"))
	}
	e.s.check("SUMeshHelperGetVertexIndices", helper, len(indices), &indices[0], &written)
	if written != uintptr(len(indices)) {
		panic(fmt.Errorf("incomplete SDK mesh attribute"))
	}
	var front, back ref
	e.s.call("SUFaceGetFrontMaterial", face, &front)
	e.s.call("SUFaceGetBackMaterial", face, &back)
	rawFront, rawBack := front, back
	if front == 0 {
		front = inherited
	}
	if back == 0 {
		back = inherited
	}
	// 只有两个方向都显式上了不同材质时才需要两套三角形。
	// 默认白背面与已着色正面共面会让硬件相交结果不稳定。
	type paint struct {
		side     int
		material ref
	}
	sides := []paint{{0, front}}
	if rawFront == 0 && rawBack != 0 {
		sides[0] = paint{1, back}
	} else if rawFront != 0 && rawBack != 0 && front != back {
		sides = append(sides, paint{1, back})
	}
	e.sourceTriangles += int(triangles)
	for _, painted := range sides {
		side, material := painted.side, painted.material
		id := e.material(material, len(sides) == 1)
		b := batches[id]
		if b == nil {
			b = &batch{}
			batches[id] = b
		}
		coords := scratch(&e.coords, int(count))
		coordName := "SUMeshHelperGetFrontSTQCoords"
		direct := rawFront
		if side == 1 {
			coordName = "SUMeshHelperGetBackSTQCoords"
			direct = rawBack
		}
		e.s.check(coordName, helper, count, &coords[0], &written)
		if written != uintptr(count) {
			panic(fmt.Errorf("incomplete SDK mesh attribute"))
		}
		scaleS, scaleT := 1.0, 1.0
		if direct == 0 && material != 0 {
			if v, ok := e.scales[material]; ok {
				scaleS, scaleT = v[0], v[1]
			} else {
				var texture ref
				if e.s.call("SUMaterialGetTexture", material, &texture) == 0 && texture != 0 {
					var width, height uintptr
					e.s.check("SUTextureGetDimensions", texture, &width, &height, &scaleS, &scaleT)
					if scaleS == 0 {
						scaleS = 1
					}
					if scaleT == 0 {
						scaleT = 1
					}
				}
				if e.scales == nil {
					e.scales = make(map[ref][2]float64)
				}
				e.scales[material] = [2]float64{scaleS, scaleT}
			}
		}
		base := uint32(len(b.pos) / 3)
		for i, p := range positions {
			n := normals[i]
			sign := 1.0
			if side == 1 {
				sign = -1
			}
			length := math.Sqrt(n[0]*n[0] + n[1]*n[1] + n[2]*n[2])
			if length == 0 {
				n = vec{0, 0, 1}
				length = 1
			}
			q := coords[i][2]
			if math.Abs(q) < 1e-12 {
				q = 1
			}
			b.pos = append(b.pos, float32(p[0]), float32(p[1]), float32(p[2]))
			b.normals = append(b.normals, float32(n[0]*sign/length), float32(n[1]*sign/length), float32(n[2]*sign/length))
			b.uv = append(b.uv, float32(coords[i][0]/q*scaleS), float32(1-coords[i][1]/q*scaleT))
		}
		for i := 0; i < len(indices); i += 3 {
			a, c, d := indices[i], indices[i+1], indices[i+2]
			if a >= count || c >= count || d >= count {
				panic(fmt.Errorf("invalid SDK mesh indices"))
			}
			if side == 1 {
				c, d = d, c
			}
			b.indices = append(b.indices, base+uint32(a), base+uint32(c), base+uint32(d))
		}
		e.triangles += int(triangles)
	}
}
func linear(c byte) float64 {
	x := float64(c) / 255
	if x <= .04045 {
		return x / 12.92
	}
	return math.Pow((x+.055)/1.055, 2.4)
}
func (e *exporter) material(material ref, double bool) int {
	key := materialKey{material, double}
	if id, ok := e.materialCache[key]; ok {
		return id
	}
	name := "Default"
	color := [4]byte{230, 230, 230, 255}
	opacity := 1.0
	var texture ref
	if material != 0 {
		name = e.s.text("SUMaterialGetName", material)
		e.s.call("SUMaterialGetColor", material, &color)
		var use byte
		if e.s.call("SUMaterialGetUseOpacity", material, &use) == 0 && use != 0 {
			e.s.check("SUMaterialGetOpacity", material, &opacity)
		}
		e.s.call("SUMaterialGetTexture", material, &texture)
	}
	pbr := obj{"baseColorFactor": []float64{linear(color[0]), linear(color[1]), linear(color[2]), opacity}, "metallicFactor": 0, "roughnessFactor": .8}
	m := obj{"name": name, "pbrMetallicRoughness": pbr, "doubleSided": double}
	if opacity < 1 {
		m["alphaMode"] = "BLEND"
	}
	if texture != 0 {
		tex, err := e.texture(texture)
		if err != nil {
			e.warn(fmt.Sprintf("Texture %s could not be decoded: %v", name, err))
		} else {
			pbr["baseColorTexture"] = obj{"index": tex}
			pbr["baseColorFactor"] = []float64{1, 1, 1, opacity}
			var alpha byte
			if e.s.call("SUTextureGetUseAlphaChannel", texture, &alpha) == 0 && alpha != 0 && opacity >= 1 {
				m["alphaMode"] = "MASK"
				m["alphaCutoff"] = .5
			}
		}
	}
	id := len(e.materials)
	e.materials = append(e.materials, m)
	e.materialCache[key] = id
	return id
}
func (e *exporter) texture(texture ref) (id int, err error) {
	if id, ok := e.textureCache[texture]; ok {
		return id, nil
	}
	start := time.Now()
	defer func() { e.textureTime += time.Since(start) }()
	// Texture decoding failure is a visible diagnostic, not silent loss of all geometry.
	defer func() {
		if problem := recover(); problem != nil {
			err = fmt.Errorf("%v", problem)
		}
	}()
	var image ref
	e.s.check("SUImageRepCreate", &image)
	defer e.s.call("SUImageRepRelease", &image)
	e.s.check("SUTextureGetColorizedImageRep", texture, &image)
	path := filepath.Join(e.work, fmt.Sprintf("texture-%d.png", len(e.images)))
	e.s.check("SUImageRepSaveToFile", image, cstr(path))
	data, err := os.ReadFile(path)
	must(err)
	view := e.view(data)
	id = len(e.textures)
	e.images = append(e.images, obj{"bufferView": view, "mimeType": "image/png"})
	e.textures = append(e.textures, obj{"source": len(e.images) - 1})
	e.textureCache[texture] = id
	return id, nil
}
func (e *exporter) view(data []byte) int {
	for len(e.bin)%4 != 0 {
		e.bin = append(e.bin, 0)
	}
	if len(e.bin)+len(data) > 1<<30 {
		panic(fmt.Errorf("converted GLB exceeds 1 GiB budget"))
	}
	id := len(e.views)
	e.views = append(e.views, obj{"buffer": 0, "byteOffset": len(e.bin), "byteLength": len(data)})
	e.bin = append(e.bin, data...)
	return id
}
func (e *exporter) floats(values []float32, size int, bounds bool) int {
	data := make([]byte, len(values)*4)
	min, max := make([]float32, size), make([]float32, size)
	for i, v := range values {
		if math.IsNaN(float64(v)) || math.IsInf(float64(v), 0) {
			panic(fmt.Errorf("non-finite SKP geometry"))
		}
		binary.LittleEndian.PutUint32(data[i*4:], math.Float32bits(v))
		axis := i % size
		if i < size || v < min[axis] {
			min[axis] = v
		}
		if i < size || v > max[axis] {
			max[axis] = v
		}
	}
	view := e.view(data)
	e.views[view]["target"] = 34962
	a := obj{"bufferView": view, "componentType": 5126, "count": len(values) / size, "type": fmt.Sprintf("VEC%d", size)}
	if bounds {
		a["min"] = min
		a["max"] = max
	}
	id := len(e.accessors)
	e.accessors = append(e.accessors, a)
	return id
}
func (e *exporter) indices(values []uint32) int {
	data := make([]byte, len(values)*4)
	for i, v := range values {
		binary.LittleEndian.PutUint32(data[i*4:], v)
	}
	id := len(e.accessors)
	view := e.view(data)
	e.views[view]["target"] = 34963
	e.accessors = append(e.accessors, obj{"bufferView": view, "componentType": 5125, "count": len(values), "type": "SCALAR"})
	return id
}
func writeGLB(path string, doc obj, bin []byte) {
	data, err := json.Marshal(doc)
	must(err)
	for len(data)%4 != 0 {
		data = append(data, ' ')
	}
	for len(bin)%4 != 0 {
		bin = append(bin, 0)
	}
	if 28+len(data)+len(bin) > math.MaxUint32 {
		panic(fmt.Errorf("intermediate GLB exceeds its 32-bit container length"))
	}
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	must(err)
	defer f.Close()
	for _, v := range []uint32{0x46546c67, 2, uint32(28 + len(data) + len(bin)), uint32(len(data)), 0x4e4f534a} {
		must(binary.Write(f, binary.LittleEndian, v))
	}
	_, err = f.Write(data)
	must(err)
	must(binary.Write(f, binary.LittleEndian, uint32(len(bin))))
	must(binary.Write(f, binary.LittleEndian, uint32(0x004e4942)))
	_, err = f.Write(bin)
	must(err)
	must(f.Sync())
}
