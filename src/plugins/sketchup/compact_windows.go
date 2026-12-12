//go:build windows && amd64

package main

import "math"

// 只在同一网格的同一材质批次内复用完全相同的八个 float32 位模式。
// 哈希槽保存压紧后的下标+1，不保留第二份顶点。碰撞只会错过复用机会，
// 绝不会合并不相等的属性。限制临时工作集，而不是限制模型或批次大小。
type compactScratch struct {
	slots, remap  []uint32
	before, after int
}

func (b *batch) key(i int) [8]uint32 {
	p, n, t := b.pos[3*i:3*i+3], b.normals[3*i:3*i+3], b.uv[2*i:2*i+2]
	return [8]uint32{math.Float32bits(p[0]), math.Float32bits(p[1]), math.Float32bits(p[2]), math.Float32bits(n[0]), math.Float32bits(n[1]), math.Float32bits(n[2]), math.Float32bits(t[0]), math.Float32bits(t[1])}
}
func (s *compactScratch) compact(b *batch) {
	count := len(b.pos) / 3
	s.before += count
	if count < 3 {
		s.after += count
		return
	}
	size := 16
	for size < count*2 && size < 1<<20 {
		size *= 2
	}
	slots := scratch(&s.slots, size)
	clear(slots)
	remap := scratch(&s.remap, count)
	next := 0
	for i := 0; i < count; i++ {
		key := b.key(i)
		// 空间位置决定候选桶；法线、UV 与位置一起逐位比较。
		hash := key[0]*0x9e3779b1 ^ key[1]*0x85ebca77 ^ key[2]*0xc2b2ae3d
		hash ^= hash >> 16
		hash *= 0x7feb352d
		hash ^= hash >> 15
		hash *= 0x846ca68b
		hash ^= hash >> 16
		slot := int(hash) & (size - 1)
		old := slots[slot]
		if old != 0 && b.key(int(old-1)) == key {
			remap[i] = old - 1
			continue
		}
		remap[i] = uint32(next)
		slots[slot] = uint32(next + 1)
		if next != i {
			copy(b.pos[next*3:], b.pos[i*3:i*3+3])
			copy(b.normals[next*3:], b.normals[i*3:i*3+3])
			copy(b.uv[next*2:], b.uv[i*2:i*2+2])
		}
		next++
	}
	s.after += next
	if next == count {
		return
	}
	for i, j := range b.indices {
		b.indices[i] = remap[j]
	}
	b.pos = b.pos[:next*3]
	b.normals = b.normals[:next*3]
	b.uv = b.uv[:next*2]
}
