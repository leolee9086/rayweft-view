// Windows 本机模型安装器：只解压已固定版本的一个成员，不执行第三方代码。
package main

import (
	"compress/flate"
	"context"
	"crypto/sha256"
	_ "embed"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

//go:embed manifest.json
var manifest []byte

// 固定版本各张量在原始文件中的偏移，与已校验的清单一一对应。
var offsets = [...]int{4820471, 4842242, 9328581, 25327780, 129067063, 146347994, 151367709, 152164800, 152248603, 152318614, 4862990, 5060250, 5257510, 5454770, 5652030, 5882042, 6571350, 7260658, 7949966, 8639274, 9349329, 10038637, 10727945, 11548309, 12072673, 12335917, 13253561, 13516805, 14041169, 14304413, 15222057, 15485301, 16009665, 16272909, 17190553, 17453797, 17978161, 18241405, 19159049, 19422293, 19946657, 20209901, 21127545, 21390789, 21915153, 22178397, 23096041, 23359285, 23883649, 24146893, 25064537, 25348528, 25872892, 26136136, 27053780, 27317024, 27841404, 32035800, 36232228, 1170295, 39378238, 40428938, 44623334, 48819762, 635953, 51965772, 53016472, 57210868, 61407296, 43750, 64553306, 65604006, 69798402, 73994830, 378675, 77140840, 78191540, 82385936, 86582364, 1256686, 89728374, 90779074, 94973470, 99169898, 893362, 102315908, 103366608, 107561004, 111757432, 846987, 114903442, 115954142, 120148538, 124344966, 95938, 127490976, 128541676, 129089859, 129614223, 129877467, 130795111, 131058355, 131582719, 131845963, 132763607, 133026851, 133551215, 133814459, 134732103, 134995347, 135519711, 135782955, 136700599, 136963843, 137488207, 137751451, 138669095, 138932339, 139456703, 139719947, 140637591, 140900835, 141425199, 141688443, 142606087, 142869331, 143393695, 143656939, 144574583, 144837827, 145658687, 146409830, 147099138, 147788446, 148477754, 149167062, 149856370, 150545678, 150775930, 150973190, 151170450, 151429545, 151626805, 151824065, 151894189, 151956025, 152017861, 152079697, 152102557, 152123305, 152144053, 48684, 152226720}

const source = "https://github.com/NVIDIAGameWorks/rtx-remix/releases/download/remix-1.6.1/rtx-remix-for-x64-games-release-remix-1.6.1.zip"
const start = 313080778
const compressed = 188402948
const length = 266424944

var ctx, stop = context.WithCancel(context.Background())

func fetch() ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, "GET", source, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Range", fmt.Sprintf("bytes=%d-%d", start, start+compressed-1))
	req.Header.Set("Accept-Encoding", "identity")
	client := http.Client{Timeout: 12 * time.Minute}
	res, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer res.Body.Close()
	switch res.StatusCode {
	case 206:
		if res.Header.Get("Content-Range") != fmt.Sprintf("bytes %d-%d/557087446", start, start+compressed-1) {
			return nil, fmt.Errorf("下载范围不符")
		}
	case 200:
		if _, err = io.CopyN(io.Discard, res.Body, start); err != nil {
			return nil, err
		}
	default:
		return nil, fmt.Errorf("下载失败 HTTP %d", res.StatusCode)
	}
	rd := flate.NewReader(io.LimitReader(res.Body, compressed))
	defer rd.Close()
	data := make([]byte, length)
	if _, err = io.ReadFull(rd, data); err != nil {
		return nil, err
	}
	if fmt.Sprintf("%x", sha256.Sum256(data)) != "2bc19bc09a7b89dd44f73e2ac0108fcc586e2154bdd0830f242f4f040e28789f" {
		return nil, fmt.Errorf("原始模型摘要不匹配")
	}
	return data, nil
}
func install(dest string) error {
	var m struct {
		Stages []struct {
			ID, File, Sha256 string
			PackedByteLength int
		}
		Tensors []struct {
			Stage                   string
			StageOffset, ByteLength int
		}
	}
	if fmt.Sprintf("%x", sha256.Sum256(manifest)) != "8239b5a6b9412d980f1e205b5146dd7a32a38be4e2d443921fac5514d041a549" || json.Unmarshal(manifest, &m) != nil || len(m.Tensors) != len(offsets) {
		return fmt.Errorf("内置清单异常")
	}
	parent := filepath.Dir(dest)
	if err := os.MkdirAll(parent, 0700); err != nil {
		return err
	}
	// 零共享打开锁文件，持有者退出由系统释放；锁内重新判断是否已有完整安装。
	name, err := syscall.UTF16PtrFromString(dest + ".lock")
	if err != nil {
		return err
	}
	for {
		h, err := syscall.CreateFile(name, syscall.GENERIC_WRITE, 0, nil, syscall.OPEN_ALWAYS, syscall.FILE_ATTRIBUTE_NORMAL, 0)
		if err == nil {
			defer syscall.CloseHandle(h)
			break
		}
		if err != syscall.Errno(32) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(250 * time.Millisecond):
		}
	}
	if _, err := os.Stat(filepath.Join(dest, "manifest.json")); err == nil {
		return nil
	}
	tmp, err := os.MkdirTemp(parent, ".install-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	if err = os.Mkdir(filepath.Join(tmp, "model"), 0700); err != nil {
		return err
	}
	data, err := fetch()
	if err != nil {
		return err
	}
	for _, s := range m.Stages {
		buf := make([]byte, s.PackedByteLength)
		for i, t := range m.Tensors {
			if t.Stage == s.ID {
				copy(buf[t.StageOffset:], data[offsets[i]:offsets[i]+t.ByteLength])
			}
		}
		if fmt.Sprintf("%x", sha256.Sum256(buf)) != s.Sha256 {
			return fmt.Errorf("分片校验失败: %s", s.File)
		}
		if err = os.WriteFile(filepath.Join(tmp, "model", s.File), buf, 0600); err != nil {
			return err
		}
	}
	if err = os.WriteFile(filepath.Join(tmp, "manifest.json"), manifest, 0600); err != nil {
		return err
	}
	return os.Rename(tmp, dest)
}
func main() {
	// 父进程退出时管道随之关闭，取消网络请求并由 defer 清理未发布的临时目录。
	if inf, err := os.Stdin.Stat(); err == nil && inf.Mode()&os.ModeNamedPipe != 0 {
		go func() { var b [1]byte; os.Stdin.Read(b[:]); stop() }()
	}
	if len(os.Args) != 2 {
		os.Exit(2)
	}
	if err := install(os.Args[1]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
