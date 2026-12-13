//go:build windows && amd64

// rayweft-skp reads one model using the locally installed SketchUp C API.
// The SDK is not redistributed. Each invocation owns its SDK state and temp files.
package main

import (
	"github.com/leolee9086/rayweft-view/plugins/sketchup/shm"

	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"image"
	"image/png"
	"io"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"sort"
	"strings"
	"syscall"
	"time"
	"unsafe"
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
func (s *sdk) proc(name string) *syscall.Proc {
	p := s.procs[name]
	if p == nil {
		var err error
		p, err = s.dll.FindProc(name)
		must(err)
		s.procs[name] = p
	}
	return p
}

// 高频接口固定参数类型，避免每个面的每个属性都走反射和动态装箱。
// 指针转换必须直接出现在 Proc.Call 的实参位置，Go 的 uintptrescapes
// 规则保证同步调用期间的生命周期。SDK 不持有返回后的缓冲区地址。
func output[T byte | uintptr](s *sdk, name string, input ref, dst *T) uintptr {
	code, _, _ := s.proc(name).Call(input, uintptr(unsafe.Pointer(dst)))
	return code
}
func checked(name string, code uintptr) {
	if code != 0 {
		panic(fmt.Errorf("%s: SDK code %d", name, code))
	}
}
func attribute[T vec | uintptr](s *sdk, name string, helper ref, buf []T) {
	var written uintptr
	code, _, _ := s.proc(name).Call(helper, uintptr(len(buf)), uintptr(unsafe.Pointer(&buf[0])), uintptr(unsafe.Pointer(&written)))
	checked(name, code)
	if written != uintptr(len(buf)) {
		panic(fmt.Errorf("%s: incomplete SDK mesh attribute", name))
	}
}
func (s *sdk) call(name string, args ...any) uintptr {
	p := s.proc(name)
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

// UCRT 关闭旧句柄后不能让 Go 的终结器再关闭同一数值（可能已经被复用）。
var inheritedOutput = os.Stdout

// 进程只处理一次请求。复制启动时的 Go 文件句柄给 RWAS；在加载 SDK 及其
// C 运行库前就改掉 Win32 默认输出，避免纹理探测日志夹进资产流（包括退出刷新）。
func isolateAssetOutput() (*os.File, error) {
	// UCRT 可能在 main 前就缓存了 fd 1。_dup2 会关闭旧句柄，故先复制给资产通道。
	proc, err := syscall.GetCurrentProcess()
	if err != nil {
		return nil, err
	}
	var h syscall.Handle
	if err := syscall.DuplicateHandle(proc, syscall.Handle(inheritedOutput.Fd()), proc, &h, 0, false, syscall.DUPLICATE_SAME_ACCESS); err != nil {
		return nil, err
	}
	stream := os.NewFile(uintptr(h), "RWAS")
	crt := syscall.NewLazyDLL("ucrtbase.dll")
	dup := crt.NewProc("_dup2")
	if err := dup.Find(); err != nil {
		stream.Close()
		return nil, err
	}
	if code, _, _ := dup.Call(2, 1); int32(code) != 0 {
		stream.Close()
		return nil, fmt.Errorf("redirect C stdout: %d", int32(code))
	}
	set := syscall.NewLazyDLL("kernel32.dll").NewProc("SetStdHandle")
	ok, _, err := set.Call(uintptr(uint32(0xfffffff5)), os.Stderr.Fd()) // STD_OUTPUT_HANDLE = -11
	if ok == 0 {
		stream.Close()
		return nil, fmt.Errorf("redirect SDK stdout: %w", err)
	}
	os.Stdout = os.Stderr
	return stream, nil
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
		panic(fmt.Errorf("usage: rayweft-skp input.skp work-directory"))
	}
	asset, err := isolateAssetOutput()
	must(err)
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
		defer func() {
			if model != 0 {
				api.call("SUModelRelease", &model)
			}
		}()
	}
	if code != 0 {
		panic(fmt.Errorf("Cannot read SKP (SketchUp code %d): damaged, unsupported, or newer than the installed reader", code))
	}
	work, err := os.MkdirTemp(os.Args[2], "skp-images-")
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
	// SketchUp uses inches, right-handed Z-up. Rayweft uses meters, Y-up.
	e.walk(entities, 0, name, matrix{.0254, 0, 0, 0, 0, 0, -.0254, 0, 0, .0254, 0, 0, 0, 0, 0, 1}, 0)
	if e.triangles == 0 {
		panic(fmt.Errorf("SKP has no visible triangulated faces (empty, hidden-only, or line-only model)"))
	}
	e.warn("SketchUp edges, annotations, scenes, section cuts, and procedural/render-plugin materials are not imported.")
	warnings := make([]string, 0, len(e.warnings))
	for w := range e.warnings {
		warnings = append(warnings, w)
	}
	sort.Strings(warnings)
	walked := time.Since(started)
	updates.Publish(3)
	// 此时所有角点、材质及编码器输入都是独立 Go 数据。传输与 SDK 释放并行，
	// 不把任何 SU 引用交给工作线程。两者均完成才报告成功并退出。
	sent := make(chan transfer, 1)
	go func() { sent <- e.transfer(asset) }()
	releasedAt := time.Now()
	releaseCode := api.call("SUModelRelease", &model)
	releaseTime := time.Since(releasedAt)
	model = 0
	result := <-sent
	checked("SUModelRelease", releaseCode)
	must(result.err)
	report, err := json.Marshal(obj{"vertices_in": e.vertices.before, "vertices_out": e.vertices.after, "sdk_ms": loaded.Milliseconds(), "geometry_ms": (walked - loaded - e.textureTime).Milliseconds(), "textures_ms": e.textureTime.Milliseconds(), "serialize_ms": result.elapsed.Milliseconds(), "release_ms": releaseTime.Milliseconds(), "tail_ms": (time.Since(started) - walked).Milliseconds(), "triangles": e.triangles, "sourceTriangles": e.sourceTriangles, "nodes": len(e.nodes), "meshes": len(e.meshes), "materials": len(e.materials), "textures": len(e.images), "warnings": warnings})
	must(err)
	fmt.Fprintln(os.Stderr, string(report))
}

type materialKey struct {
	material ref
	double   bool
}
type meshKey struct{ entities, material ref }
type batch struct {
	material         uint32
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
	vertices                   compactScratch
	positions, normals, coords []vec
	faceIndices                []uintptr
	scales                     map[ref][2]float64
	textureTime                time.Duration
	visibility                 map[ref]bool
	s                          *sdk
	work                       string
	nodes, materials           []obj
	meshes                     [][]*batch
	images                     []<-chan []byte
	encoders                   chan struct{}
	materialCache              map[materialKey]int
	textureCache               map[ref]int
	meshCache                  map[meshKey]int
	stack                      map[ref]bool
	warnings                   map[string]bool
	triangles, sourceTriangles int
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
	checked("SUDrawingElementGetHidden", output(e.s, "SUDrawingElementGetHidden", draw, &hidden))
	if hidden != 0 {
		return false
	}
	var layer ref
	if output(e.s, "SUDrawingElementGetLayer", draw, &layer) == 0 && layer != 0 {
		if value, ok := e.visibility[layer]; ok {
			return value
		}
		if output(e.s, "SULayerGetVisibility", layer, &visible) == 0 {
			if e.visibility == nil {
				e.visibility = make(map[ref]bool)
			}
			e.visibility[layer] = visible != 0
			return visible != 0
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
		draw, _, _ := e.s.proc("SUFaceToDrawingElement").Call(face)
		if !e.visible(draw) {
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
	parts := make([]*batch, 0, len(ids))
	for _, id := range ids {
		b := batches[id]
		e.vertices.compact(b)
		b.material = uint32(id)
		parts = append(parts, b)
	}
	index := len(e.meshes)
	e.meshes = append(e.meshes, parts)
	e.meshCache[key] = index
	return index
}
func (e *exporter) face(face, inherited ref, batches map[int]*batch) {
	var helper ref
	code, _, _ := e.s.proc("SUMeshHelperCreate").Call(uintptr(unsafe.Pointer(&helper)), face)
	checked("SUMeshHelperCreate", code)
	defer func() { e.s.proc("SUMeshHelperRelease").Call(uintptr(unsafe.Pointer(&helper))) }()
	var count, triangles uintptr
	checked("SUMeshHelperGetNumVertices", output(e.s, "SUMeshHelperGetNumVertices", helper, &count))
	checked("SUMeshHelperGetNumTriangles", output(e.s, "SUMeshHelperGetNumTriangles", helper, &triangles))
	if count == 0 || triangles == 0 {
		return
	}
	if count > math.MaxUint32 || triangles > math.MaxUint32/3 {
		panic(fmt.Errorf("face exceeds GPU index range"))
	}
	positions := scratch(&e.positions, int(count))
	normals := scratch(&e.normals, int(count))
	indices := scratch(&e.faceIndices, int(triangles*3))
	attribute(e.s, "SUMeshHelperGetVertices", helper, positions)
	attribute(e.s, "SUMeshHelperGetNormals", helper, normals)
	attribute(e.s, "SUMeshHelperGetVertexIndices", helper, indices)
	var front, back ref
	output(e.s, "SUFaceGetFrontMaterial", face, &front)
	output(e.s, "SUFaceGetBackMaterial", face, &back)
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
		attribute(e.s, coordName, helper, coords)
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
		if uint64(len(b.pos)/3)+uint64(count) > math.MaxUint32 {
			panic("mesh index overflow")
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
	m := obj{"name": name, "color": []float64{linear(color[0]), linear(color[1]), linear(color[2]), opacity}, "double": double}
	if texture != 0 {
		tex, err := e.texture(texture)
		if err != nil {
			e.warn(fmt.Sprintf("Texture %s could not be decoded: %v", name, err))
		} else {
			m["image"] = tex
			m["color"] = []float64{1, 1, 1, opacity}
			var alpha byte
			if e.s.call("SUTextureGetUseAlphaChannel", texture, &alpha) == 0 && alpha != 0 && opacity >= 1 {

				m["cutoff"] = .5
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
	result := make(chan []byte, 1)
	var w, h uintptr
	e.s.check("SUImageRepGetPixelDimensions", image, &w, &h)
	if w == 0 || h == 0 || w > math.MaxInt/4/h {
		return 0, fmt.Errorf("invalid image size %d x %d", w, h)
	}
	if e.encoders == nil {
		e.encoders = make(chan struct{}, min(4, runtime.GOMAXPROCS(0)))
	}
	e.encoders <- struct{}{}
	started := false
	defer func() {
		if !started {
			<-e.encoders
		}
	}()
	pixels := make([]byte, int(w*h*4))
	// 旧 SDK 若无该入口，也能正常读取。
	proc := e.s.procs["SUImageRepGetDataAsColors"]
	if proc == nil {
		proc, _ = e.s.dll.FindProc("SUImageRepGetDataAsColors")
		e.s.procs["SUImageRepGetDataAsColors"] = proc
	}
	if proc == nil || e.s.call("SUImageRepGetDataAsColors", image, &pixels[0]) != 0 {
		// 旧图像类型保留 SDK 编码通路。
		path := filepath.Join(e.work, fmt.Sprintf("texture-%d.png", len(e.images)))
		e.s.check("SUImageRepSaveToFile", image, cstr(path))
		data, err := os.ReadFile(path)
		must(err)
		result <- data
	} else {
		// GetDataAsColors 返回逐行 SUColor (RGBA)，含调色后的非预乘透明通道。
		started = true
		go func() { defer func() { <-e.encoders }(); result <- encodeTexture(pixels, int(w), int(h)) }()
	}
	id = len(e.images)
	e.images = append(e.images, result)
	e.textureCache[texture] = id
	return id, nil
}

// SDK 仅由导入线程访问，编码工作者只接管已复制的 Go 字节。
func encodeTexture(pixels []byte, w, h int) []byte {
	img := &image.NRGBA{Pix: pixels, Stride: w * 4, Rect: image.Rect(0, 0, w, h)}
	var buf bytes.Buffer
	encoder := png.Encoder{CompressionLevel: png.BestSpeed}
	// bytes.Buffer 不返回写入错误；无效的图像不可作为成功结果发送。
	if encoder.Encode(&buf, img) != nil {
		return nil
	}
	return buf.Bytes()
}

// Windows x64 小端。只发送连续数值数组，不暴露 Go 对象、指针或结构体布局。
func raw[T uint32 | float32](out io.Writer, values []T) {
	if len(values) == 0 {
		return
	}
	_, err := out.Write(unsafe.Slice((*byte)(unsafe.Pointer(&values[0])), len(values)*4))
	must(err)
}

type transfer struct {
	elapsed time.Duration
	err     error
}

// 把异步写管道失败带回 SDK 所在的主线程，确保 SDK 及工作目录按栈顺序清理。
func (e *exporter) transfer(dst io.Writer) (result transfer) {
	start := time.Now()
	defer func() {
		result.elapsed = time.Since(start)
		if failure := recover(); failure != nil {
			result.err = fmt.Errorf("asset transfer: %v", failure)
		}
	}()
	e.send(dst)
	return
}
func (e *exporter) send(dst io.Writer) {
	w := bufio.NewWriterSize(dst, 128<<10)
	header, err := json.Marshal(obj{"nodes": e.nodes, "materials": e.materials, "images": len(e.images), "meshes": len(e.meshes)})
	must(err)
	// 元数据与批次数量独立于二进制载荷，总体长度不受 32 位容器限制。
	_, err = w.WriteString("RWAS0001")
	must(err)
	blob := func(b []byte) {
		n := uint64(len(b))
		raw(w, []uint32{uint32(n), uint32(n >> 32)})
		_, err := w.Write(b)
		must(err)
	}
	blob(header)
	for _, mesh := range e.meshes {
		if len(mesh) > math.MaxUint32 {
			panic("too many batches")
		}
		raw(w, []uint32{uint32(len(mesh))})
		for _, b := range mesh {
			n := len(b.pos) / 3
			if n == 0 || n > math.MaxUint32 || len(b.pos) != 3*n || len(b.normals) != 3*n || len(b.uv) != 2*n || len(b.indices) > math.MaxUint32 {
				panic("invalid mesh layout")
			}
			raw(w, []uint32{b.material, uint32(n), uint32(len(b.indices))})
			raw(w, b.pos)
			raw(w, b.normals)
			raw(w, b.uv)
			raw(w, b.indices)
		}
	}
	for _, img := range e.images {
		data := <-img
		if len(data) == 0 {
			panic("PNG encoding failed")
		}
		blob(data)
	}
	must(w.Flush())
}
