//! Win32 细节：当前登录用户 SID、仅该用户可访问的管道安全描述符，以及实际 DACL 校验。

use std::ffi::c_void;
use std::io;
use std::ptr;

use anyhow::{Result, ensure};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// 当前登录用户的 SID 字符串（S-1-5-21-...）。
pub(crate) fn current_user_sid() -> Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    ensure!(
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } != 0,
        "无法打开当前进程令牌：{}",
        io::Error::last_os_error()
    );
    let result = token_user_sid(token);
    unsafe { CloseHandle(token) };
    result
}

fn token_user_sid(token: HANDLE) -> Result<String> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut len) };
    ensure!(
        len > 0,
        "无法查询当前用户令牌信息：{}",
        io::Error::last_os_error()
    );
    let mut buffer = vec![0u8; len as usize];
    ensure!(
        unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), len, &mut len) }
            != 0,
        "无法读取当前用户令牌信息：{}",
        io::Error::last_os_error()
    );
    // SID 位于缓冲区内部，按可能未对齐的方式读取 TOKEN_USER 头。
    let user = unsafe { ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
    sid_to_string(user.User.Sid)
}

fn sid_to_string(sid: *mut c_void) -> Result<String> {
    let mut raw: *mut u16 = ptr::null_mut();
    ensure!(
        unsafe { ConvertSidToStringSidW(sid, &mut raw) } != 0,
        "无法把当前用户 SID 转成字符串：{}",
        io::Error::last_os_error()
    );
    let text = unsafe { wide_to_string(raw) };
    unsafe { LocalFree(raw.cast()) };
    Ok(text)
}

unsafe fn wide_to_string(raw: *const u16) -> String {
    let mut len = 0usize;
    while unsafe { *raw.add(len) } != 0 {
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(raw, len) };
    String::from_utf16_lossy(slice)
}

/// 仅当前登录用户可访问、禁止继承的受保护 DACL（D:P(A;;GA;;;<当前用户 SID>)）。
pub(crate) struct Security {
    sd: *mut c_void,
    attrs: SECURITY_ATTRIBUTES,
}

impl Security {
    pub(crate) fn current_user() -> Result<Self> {
        let sid = current_user_sid()?;
        let sddl = format!("D:P(A;;GA;;;{sid})");
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd: *mut c_void = ptr::null_mut();
        ensure!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            } != 0,
            "无法构造仅当前用户可访问的管道安全描述符：{}",
            io::Error::last_os_error()
        );
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        Ok(Self { sd, attrs })
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        (&mut self.attrs as *mut SECURITY_ATTRIBUTES).cast()
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        unsafe { LocalFree(self.sd) };
    }
}

/// 创建本机命名管道服务端实例：仅当前用户可访问、拒绝远程客户端、字节流模式。
/// `first` 仅用于本次启用的第一个实例，保证同名管道没有被别的进程抢先创建。
pub(crate) fn create_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let mut security = Security::current_user().map_err(|e| io::Error::other(format!("{e:#}")))?;
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .pipe_mode(PipeMode::Byte);
    // SAFETY: attrs 指向本函数内有效的 SECURITY_ATTRIBUTES，安全描述符在调用期间存活。
    unsafe { options.create_with_security_attributes_raw(name, security.as_mut_ptr()) }
}

/// 读取管道实际生效的 DACL（SDDL），测试用它核对没有放给其他用户或组。
#[cfg(test)]
pub(crate) fn pipe_dacl_sddl(handle: HANDLE) -> Result<String> {
    use anyhow::anyhow;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let mut sd: *mut c_void = ptr::null_mut();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    ensure!(
        status == 0,
        "读取管道安全描述符失败：{}",
        io::Error::from_raw_os_error(status as i32)
    );
    let mut text: *mut u16 = ptr::null_mut();
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            ptr::null_mut(),
        )
    };
    let result = if ok == 0 {
        Err(anyhow!(
            "无法把管道 DACL 转成 SDDL：{}",
            io::Error::last_os_error()
        ))
    } else {
        Ok(unsafe { wide_to_string(text) })
    };
    if !text.is_null() {
        unsafe { LocalFree(text.cast()) };
    }
    unsafe { LocalFree(sd) };
    result
}
