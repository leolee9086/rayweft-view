//! Windows x64 单写者邮箱，由系统分页文件承载。
use cordis::{Context, Plugin, service::ServicePublishError};
use cordis_process_messages::{Messages, Receiver, Transport};
use std::{
    convert::Infallible,
    io,
    os::windows::io::{FromRawHandle, OwnedHandle},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE},
    System::Memory::*,
};

pub struct SharedMemory;
impl Plugin for SharedMemory {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Messages(Box::new(Self))))?;
        Ok(())
    }
}
struct View {
    ptr: MEMORY_MAPPED_VIEW_ADDRESS,
    _handle: OwnedHandle,
    last: u64,
}
// SAFETY: 映射与句柄由 View 独占，移动不改变视图地址；跨进程访问只用对齐的原子操作。
unsafe impl Send for View {}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.ptr);
        }
    }
}
impl Receiver for View {
    fn latest(&mut self) -> Option<u32> {
        // SAFETY: 页对齐的可写视图在 Drop 前有效。高 32 位为序号，低 32 位为业务状态。
        let word = unsafe { AtomicU64::from_ptr(self.ptr.Value.cast()) }.load(Ordering::Acquire);
        if word == self.last || word >> 32 == 0 {
            return None;
        }
        self.last = word;
        Some(word as u32)
    }
}
impl Transport for SharedMemory {
    fn attach(&self, cmd: &mut Command) -> io::Result<Box<dyn Receiver>> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let name = format!("Local\\cordis-{:032x}", u128::from_ne_bytes(nonce));
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: 名字以 NUL 终止；不接受已存在的映射，错误路径也关闭句柄。
        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                8,
                wide.as_ptr(),
            );
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let status = GetLastError();
            let owned = OwnedHandle::from_raw_handle(handle);
            if status == ERROR_ALREADY_EXISTS {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let ptr = MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, 8);
            if ptr.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            cmd.env("CORDIS_SHM_LATEST_V1", name);
            Ok(Box::new(View {
                ptr,
                _handle: owned,
                last: 0,
            }))
        }
    }
}
