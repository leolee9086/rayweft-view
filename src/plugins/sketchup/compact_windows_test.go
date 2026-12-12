//go:build windows && amd64

package main

import (
	"math"
	"testing"
)

func TestCompactCorners(t *testing.T) {
	var s compactScratch
	for pass := 0; pass < 2; pass++ {
		b := batch{indices: []uint32{0, 1, 2, 3, 4, 5, 6, 1, 2}}
		for i := 0; i < 7; i++ {
			b.pos = append(b.pos, float32(i%3), 0, 0)
			b.normals = append(b.normals, 0, 1, 0)
			b.uv = append(b.uv, 0, 0)
		}
		b.uv[4*2] = 1
		b.normals[5*3+1] = -1
		b.pos[6*3] = math.Float32frombits(1 << 31)
		var expected [][8]uint32
		for _, i := range b.indices {
			expected = append(expected, b.key(int(i)))
		}
		s.compact(&b)
		if len(b.pos) != 18 || len(b.indices) != len(expected) {
			t.Fatal("错误合并或遗漏")
		}
		for i, j := range b.indices {
			if b.key(int(j)) != expected[i] {
				t.Fatalf("角点 %d 发生变化", i)
			}
		}
	}
}
