//go:build windows && amd64

// Package shm 实现 Cordis latest-v1 单写者协议，不依赖任何模型类型。
package shm

import (
	"fmt"
	"os"
	"sync/atomic"
	"syscall"
	"unsafe"
)

type Writer struct {
	addr uintptr
	seq  uint32
}

// 未安装宿主传输时，零值写入器无需任何资源。
func Connect() (*Writer, error) {
	w := new(Writer)
	name := os.Getenv("CORDIS_SHM_LATEST_V1")
	if name == "" {
		return w, nil
	}
	wide, err := syscall.UTF16PtrFromString(name)
	if err != nil {
		return w, err
	}
	open := syscall.NewLazyDLL("kernel32.dll").NewProc("OpenFileMappingW")
	h, _, err := open.Call(syscall.FILE_MAP_WRITE, 0, uintptr(unsafe.Pointer(wide)))
	if h == 0 {
		return w, fmt.Errorf("OpenFileMappingW: %w", err)
	}
	defer syscall.CloseHandle(syscall.Handle(h))
	// 映射视图独立持有内核对象，原始句柄可立即关闭。
	w.addr, err = syscall.MapViewOfFile(syscall.Handle(h), syscall.FILE_MAP_WRITE, 0, 0, 8)
	return w, err
}

// Publish 和 Close 仅由同一个发送线程调用。序号 0 保留给未初始化状态。
func (w *Writer) Publish(value uint32) {
	if w.addr == 0 {
		return
	}
	w.seq++
	if w.seq == 0 {
		w.seq = 1
	}
	atomic.StoreUint64((*uint64)(unsafe.Pointer(w.addr)), uint64(w.seq)<<32|uint64(value))
}
func (w *Writer) Close() error {
	if w.addr == 0 {
		return nil
	}
	err := syscall.UnmapViewOfFile(w.addr)
	w.addr = 0
	return err
}
