//go:build windows && amd64

package main

import (
	"encoding/binary"
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"testing"
)

func TestGLBAlignmentAndAccessors(t *testing.T) {
	e := &exporter{}
	e.view([]byte{1, 2, 3})
	positions := e.floats([]float32{-1, 0, 2, 3, 4, 5, 0, 1, 2}, 3, true)
	indices := e.indices([]uint32{0, 1, 2})
	if e.views[1]["byteOffset"] != 4 || e.views[1]["target"] != 34962 || e.views[2]["target"] != 34963 {
		t.Fatal(e.views)
	}
	if e.accessors[positions]["count"] != 3 || e.accessors[indices]["count"] != 3 {
		t.Fatal(e.accessors)
	}
	min := e.accessors[positions]["min"].([]float32)
	max := e.accessors[positions]["max"].([]float32)
	if min[0] != -1 || max[1] != 4 || max[2] != 5 {
		t.Fatal(min, max)
	}
	doc := obj{"asset": obj{"version": "2.0"}, "buffers": []obj{{"byteLength": len(e.bin)}}, "bufferViews": e.views, "accessors": e.accessors}
	path := filepath.Join(t.TempDir(), "fixture.glb")
	writeGLB(path, doc, e.bin)
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if binary.LittleEndian.Uint32(data) != 0x46546c67 || int(binary.LittleEndian.Uint32(data[8:])) != len(data) || len(data)%4 != 0 {
		t.Fatal("bad GLB header")
	}
	length := binary.LittleEndian.Uint32(data[12:])
	var decoded obj
	if err := json.Unmarshal(data[20:20+length], &decoded); err != nil {
		t.Fatal(err)
	}
	if binary.LittleEndian.Uint32(data[24+length:]) != 0x004e4942 {
		t.Fatal("missing BIN chunk")
	}
}

func TestGLBNeverOverwritesExistingFile(t *testing.T) {
	path := filepath.Join(t.TempDir(), "original.skp")
	if err := os.WriteFile(path, []byte("source"), 0600); err != nil {
		t.Fatal(err)
	}
	defer func() {
		if recover() == nil {
			t.Error("expected overwrite refusal")
		}
		data, err := os.ReadFile(path)
		if err != nil || string(data) != "source" {
			t.Error("original changed")
		}
	}()
	writeGLB(path, obj{}, nil)
}

func TestNonFiniteGeometryRejected(t *testing.T) {
	defer func() {
		if recover() == nil {
			t.Error("NaN should be rejected")
		}
	}()
	(&exporter{}).floats([]float32{float32(math.NaN()), 0, 0}, 3, true)
}

func TestSRGBConversion(t *testing.T) {
	if linear(0) != 0 || linear(255) != 1 || math.Abs(linear(128)-0.2158605001) > 1e-8 {
		t.Fatal("invalid sRGB conversion")
	}
}
