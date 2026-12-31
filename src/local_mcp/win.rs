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

/// 读取测试管道唯一显式授权的完整 SID。SDDL 可能把同一个账户缩写为 LA 等别名。
#[cfg(test)]
pub(crate) fn pipe_grantee_sid(handle: HANDLE) -> Result<String> {
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, GetAce,
        GetSecurityDescriptorControl, SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

    let mut dacl = ptr::null_mut();
    let mut sd = ptr::null_mut();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    ensure!(
        status == 0,
        "读取管道安全描述符失败：{}",
        io::Error::from_raw_os_error(status as i32)
    );
    // DACL、ACE 和 SID 都借用系统返回的描述符，复制 SID 后统一释放。
    let result = (|| {
        let (mut control, mut revision) = (0, 0);
        ensure!(
            unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } != 0,
            "读取管道安全描述符标志失败：{}",
            io::Error::last_os_error()
        );
        ensure!(control & SE_DACL_PROTECTED != 0, "DACL 应受保护");
        ensure!(
            !dacl.is_null() && unsafe { (*dacl).AceCount } == 1,
            "DACL 只应包含一个授权项"
        );
        let mut ace = ptr::null_mut();
        ensure!(
            unsafe { GetAce(dacl, 0, &mut ace) } != 0,
            "读取管道授权项失败：{}",
            io::Error::last_os_error()
        );
        // SAFETY: GetAce 返回有效条目；核对头部后才按普通允许项读取变长 SID。
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        ensure!(
            u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE && header.AceFlags == 0,
            "管道应只含一条显式、不继承的允许项"
        );
        let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
        ensure!(
            unsafe { (*allow).Mask } == FILE_ALL_ACCESS,
            "管道授权范围不符"
        );
        sid_to_string(unsafe { (&raw mut (*allow).SidStart).cast() })
    })();
    unsafe { LocalFree(sd) };
    result
}
