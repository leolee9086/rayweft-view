//go:build windows && amd64

package main

import (
	"bytes"
	"encoding/binary"
	"image/color"
	"image/png"
	"math"
	"testing"
)

func TestTextureRGBA(t *testing.T) {
	pixels := []byte{255, 0, 1, 255, 6, 5, 4, 127, 20, 30, 40, 0, 8, 7, 6, 255}
	img, err := png.Decode(bytes.NewReader(encodeTexture(pixels, 2, 2)))
	if err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 4; i++ {
		c := color.NRGBAModel.Convert(img.At(i%2, i/2)).(color.NRGBA)
		if !bytes.Equal([]byte{c.R, c.G, c.B, c.A}, pixels[i*4:i*4+4]) {
			t.Fatalf("pixel %d changed: %v", i, c)
		}
	}
}
func TestNativeStream(t *testing.T) {
	b := &batch{pos: []float32{1, 2, 3}, normals: []float32{0, 1, 0}, uv: []float32{0, 1}, indices: []uint32{0, 0, 0}}
	e := exporter{meshes: [][]*batch{{b}}}
	var w bytes.Buffer
	e.send(&w)
	data := w.Bytes()
	if string(data[:8]) != "RWAS0001" {
		t.Fatal("version")
	}
	pos := 16 + binary.LittleEndian.Uint64(data[8:]) + 16
	if binary.LittleEndian.Uint32(data[pos:]) != math.Float32bits(1) || uint64(len(data)) != pos+44 {
		t.Fatal("layout")
	}
}
func TestAsyncTransferFailure(t *testing.T) {
	e := exporter{meshes: [][]*batch{{{}}}}
	if result := e.transfer(&bytes.Buffer{}); result.err == nil {
		t.Fatal("asynchronous error lost")
	}
}
func TestInvalidLayout(t *testing.T) {
	defer func() {
		if recover() == nil {
			t.Fatal("invalid batch accepted")
		}
	}()
	(&exporter{meshes: [][]*batch{{{}}}}).send(&bytes.Buffer{})
}
func TestSRGBConversion(t *testing.T) {
	if linear(0) != 0 || linear(255) != 1 || math.Abs(linear(128)-0.2158605001) > 1e-8 {
		t.Fatal("invalid sRGB conversion")
	}
}
