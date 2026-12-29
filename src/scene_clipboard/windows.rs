//! Windows 跨进程选区剪贴板底层（供二进制的 `scene_clipboard` 模块使用）。
//!
//! - 只写一个自定义剪贴板格式（`RegisterClipboardFormatW`），不是文本，不落盘。
//! - 数据放在单个 `GMEM_MOVEABLE` 的 `HGLOBAL` 中；`SetClipboardData` 成功后内存所有权
//!   归系统剪贴板，源进程退出后其他进程仍可读取。
//! - 写入：先把完整数据（头部 + payload）准备进 `HGLOBAL`，再打开剪贴板，只做
//!   `EmptyClipboard` + `SetClipboardData` 两次调用就关闭，尽量短地持有剪贴板。
//! - 读取：打开剪贴板，确认格式，按 `GlobalSize` 校验头部，把 payload 复制一次进 `Vec`，
//!   随后立刻解锁并关闭剪贴板；不设任意大小上限，畸形长度一律报错。

use std::ptr;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, GetLastError, GlobalFree, HGLOBAL, HWND,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

/// 带版本号的自定义格式名；载荷格式升级时换新名字，新旧版本互不误读。
const FORMAT_NAME: &str = "RayweftView.SceneClipboard.v1";
const MAGIC: [u8; 8] = *b"RWSCLIP1";
const VERSION: u32 = 1;
/// magic(8) + version(4, LE) + payload 长度(8, LE)。
const HEADER_LEN: usize = 20;

/// 两个光纬窗口可在复制编码期间立即切换。用当前剪贴板序号命名短命事件，
/// 粘贴只在工作线程等这一轮写入；别的应用复制新内容后不再等旧任务。
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    },
};

fn event_name(sequence: u32) -> Vec<u16> {
    format!("Local\\RayweftView.SceneClipboard.v1.{sequence}\0")
        .encode_utf16()
        .collect()
}

pub(super) struct Writing {
    ready: OwnedHandle,
    sequence: u32,
}

impl Writing {
    pub(super) fn begin() -> Result<Self> {
        let sequence = sequence();
        let name = event_name(sequence);
        // 未完成时所有目标窗口都等待同一个手动复位事件，成功或失败均由 Drop 唤醒。
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, name.as_ptr()) };
        let code = unsafe { GetLastError() };
        if raw.is_null() {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        let ready = unsafe { OwnedHandle::from_raw_handle(raw) };
        if code == ERROR_ALREADY_EXISTS {
            bail!("上一次复制正在完成，请稍后再复制");
        }
        Ok(Self { ready, sequence })
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        // 写入失败也唤醒等待者。序号未变化时等待者不会粘贴旧模型。
        unsafe {
            SetEvent(self.ready.as_raw_handle());
        }
    }
}

pub(super) fn wait_for_copy() -> Result<u32> {
    let before = sequence();
    // 读者绝不创建事件：两个窗口同时粘贴，不应把另一个读者误认成未完成的复制。
    let name = event_name(before);
    let raw = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
    if raw.is_null() {
        let code = unsafe { GetLastError() };
        if code != ERROR_FILE_NOT_FOUND {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
    } else {
        let ready = unsafe { OwnedHandle::from_raw_handle(raw) };
        if unsafe { WaitForSingleObject(ready.as_raw_handle(), 30_000) } != WAIT_OBJECT_0 {
            bail!("尚未完成复制，请稍后粘贴");
        }
        if before == sequence() {
            bail!("上一次复制没有完成");
        }
    }
    Ok(sequence())
}
/// 打开剪贴板的最多尝试次数与退避区间（约 0.9 秒后放弃）。
const OPEN_ATTEMPTS: u32 = 50;
const OPEN_RETRY_MIN: Duration = Duration::from_millis(1);
const OPEN_RETRY_MAX: Duration = Duration::from_millis(20);

fn last_error() -> std::io::Error {
    std::io::Error::last_os_error()
}

/// 注册（或取回）自定义剪贴板格式 id；进程内只注册一次。
fn format_id() -> Result<u32> {
    static ID: OnceLock<u32> = OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(*id);
    }
    let mut wide: Vec<u16> = FORMAT_NAME.encode_utf16().collect();
    wide.push(0);
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    if id == 0 {
        return Err(anyhow!("RegisterClipboardFormatW 失败: {}", last_error()));
    }
    let _ = ID.set(id);
    Ok(id)
}

/// 已打开的剪贴板；离开作用域即关闭。
struct ClipboardOpen;

impl Drop for ClipboardOpen {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

/// 打开剪贴板。`OpenClipboard` 在别的进程/线程正持有时返回 ERROR_ACCESS_DENIED，
/// 这里短暂退避重试；其他错误立刻返回。适合在工作线程调用。
fn open_clipboard(hwnd: HWND) -> Result<ClipboardOpen> {
    let mut delay = OPEN_RETRY_MIN;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        if unsafe { OpenClipboard(hwnd) } != 0 {
            return Ok(ClipboardOpen);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_ACCESS_DENIED || attempt >= OPEN_ATTEMPTS {
            return Err(anyhow!(
                "打开剪贴板失败（尝试 {attempt} 次，错误码 {err}）: {}",
                std::io::Error::from_raw_os_error(err as i32)
            ));
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(OPEN_RETRY_MAX);
    }
}

/// 拥有一个可移动 `HGLOBAL`；未被移交剪贴板前在 Drop 时释放。
struct GlobalBlock(HGLOBAL);

impl GlobalBlock {
    fn alloc(size: usize) -> Result<Self> {
        debug_assert!(size > 0);
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) };
        if handle.is_null() {
            return Err(anyhow!("GlobalAlloc({size} 字节) 失败: {}", last_error()));
        }
        Ok(Self(handle))
    }

    fn handle(&self) -> HGLOBAL {
        self.0
    }

    /// 把所有权交给调用方（剪贴板）；本对象之后不再释放内存。
    fn release(mut self) -> HGLOBAL {
        let handle = self.0;
        self.0 = ptr::null_mut();
        handle
    }
}

impl Drop for GlobalBlock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}

/// 在碰剪贴板之前，把头部和 payload 一次性写进可移动 HGLOBAL。
fn prepare(bytes: &[u8]) -> Result<GlobalBlock> {
    let total = HEADER_LEN
        .checked_add(bytes.len())
        .ok_or_else(|| anyhow!("剪贴板数据长度溢出（{} 字节）", bytes.len()))?;
    let payload_len = u64::try_from(bytes.len())
        .map_err(|_| anyhow!("剪贴板数据长度 {} 超出 u64 范围", bytes.len()))?;
    let block = GlobalBlock::alloc(total)?;
    let data = unsafe { GlobalLock(block.handle()) } as *mut u8;
    if data.is_null() {
        return Err(anyhow!(
            "GlobalLock 新分配的剪贴板内存失败: {}",
            last_error()
        ));
    }
    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(&MAGIC);
    header[8..12].copy_from_slice(&VERSION.to_le_bytes());
    header[12..20].copy_from_slice(&payload_len.to_le_bytes());
    unsafe {
        ptr::copy_nonoverlapping(header.as_ptr(), data, HEADER_LEN);
        if !bytes.is_empty() {
            ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(HEADER_LEN), bytes.len());
        }
        // 单次加锁的解锁必然成功；返回 0 只表示锁计数归零，不能据此报错。
        GlobalUnlock(block.handle());
    }
    Ok(block)
}

/// 校验头部，返回要拷贝的 payload 字节数。
///
/// `available` 来自 `GlobalSize`，是可信的可用字节数。`GlobalSize` 可以大于申请长度
/// （对齐填充合法），所以只要求头部声明的长度能被容纳，多余字节不读取。
fn parse_header(header: &[u8; HEADER_LEN], available: usize) -> Result<usize> {
    if header[..8] != MAGIC {
        bail!("剪贴板数据魔数不匹配，拒绝解析");
    }
    let version = u32::from_le_bytes(header[8..12].try_into().expect("4 字节版本字段"));
    if version != VERSION {
        bail!("不支持的剪贴板数据版本 {version}（期望 {VERSION}）");
    }
    let declared = u64::from_le_bytes(header[12..20].try_into().expect("8 字节长度字段"));
    let available = u64::try_from(available).map_err(|_| anyhow!("可用数据长度超出 u64 范围"))?;
    if declared > available {
        bail!("剪贴板数据被截断：头部声明 {declared} 字节，数据区只有 {available} 字节");
    }
    usize::try_from(declared).map_err(|_| anyhow!("剪贴板数据长度 {declared} 超出本机 usize 范围"))
}

/// 剪贴板仍打开、内存仍锁定时，把 payload 复制进 Vec（唯一一次拷贝）。
fn copy_payload(data: *const u8, size: usize) -> Result<Vec<u8>> {
    if size < HEADER_LEN {
        bail!("剪贴板数据过短：{size} 字节，不足 {HEADER_LEN} 字节头部");
    }
    let mut header = [0u8; HEADER_LEN];
    unsafe {
        ptr::copy_nonoverlapping(data, header.as_mut_ptr(), HEADER_LEN);
    }
    let payload_len = parse_header(&header, size - HEADER_LEN)?;
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(payload_len)
        .map_err(|e| anyhow!("为 {payload_len} 字节剪贴板数据分配内存失败: {e}"))?;
    if payload_len > 0 {
        unsafe {
            ptr::copy_nonoverlapping(data.add(HEADER_LEN), out.as_mut_ptr(), payload_len);
            out.set_len(payload_len);
        }
    }
    Ok(out)
}

/// 把 `bytes` 发布到剪贴板，供其他进程（以及本进程退出后）读取。
///
/// `hwnd` 必须是调用方线程可用的有效窗口句柄：剪贴板所有者是它，
/// 传 0 时 `SetClipboardData` 会失败，这里直接拒绝。
pub(super) fn publish(writing: Writing, hwnd: isize, bytes: &[u8]) -> Result<()> {
    if hwnd == 0 {
        bail!("发布剪贴板需要有效的窗口句柄（OpenClipboard(NULL) 打开的剪贴板没有所有者）");
    }
    let format = format_id()?;
    // 大缓冲的分配和拷贝都在打开剪贴板之前完成。
    let block = prepare(bytes)?;
    let clipboard = open_clipboard(hwnd as HWND)?;
    if sequence() != writing.sequence {
        bail!("剪贴板已有新内容，已取消先前的复制");
    }
    if unsafe { EmptyClipboard() } == 0 {
        return Err(anyhow!("EmptyClipboard 失败: {}", last_error()));
    }
    let stored = unsafe { SetClipboardData(format, block.handle()) };
    if stored.is_null() {
        return Err(anyhow!("SetClipboardData 失败: {}", last_error()));
    }
    // 成功：内存归剪贴板所有，不能释放；未成功时 block 在 Drop 里 GlobalFree。
    let _owned_by_clipboard = block.release();
    drop(clipboard);
    Ok(())
}

/// 当前窗口站的剪贴板序号。序号变化即表示剪贴板内容被改动过，可用于本地重复粘贴
/// 缓存或竞态检测；读取失败（例如无访问权限）时为 0。
pub(super) fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// 读取本程序格式的剪贴板数据。剪贴板不是本程序格式（或为空）时返回 `Ok(None)`；
/// 是本程序格式但内容畸形时返回错误。
pub(super) fn read() -> Result<Option<Vec<u8>>> {
    let format = format_id()?;
    let clipboard = open_clipboard(ptr::null_mut())?;
    if unsafe { IsClipboardFormatAvailable(format) } == 0 {
        return Ok(None);
    }
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return Err(anyhow!(
            "GetClipboardData 失败（格式 {format}）: {}",
            last_error()
        ));
    }
    let handle = handle as HGLOBAL;
    let size = unsafe { GlobalSize(handle) };
    if size == 0 {
        return Err(anyhow!(
            "剪贴板数据长度为 0 或 GlobalSize 失败: {}",
            last_error()
        ));
    }
    let data = unsafe { GlobalLock(handle) } as *const u8;
    if data.is_null() {
        return Err(anyhow!("GlobalLock 剪贴板数据失败: {}", last_error()));
    }
    let decoded = copy_payload(data, size);
    unsafe {
        GlobalUnlock(handle);
    }
    drop(clipboard);
    decoded.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(len: u64) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[..8].copy_from_slice(&MAGIC);
        h[8..12].copy_from_slice(&VERSION.to_le_bytes());
        h[12..20].copy_from_slice(&len.to_le_bytes());
        h
    }

    #[test]
    fn header_round_trips() {
        assert_eq!(parse_header(&header(0), 0).unwrap(), 0);
        assert_eq!(parse_header(&header(4096), 4096).unwrap(), 4096);
        // GlobalSize 允许大于申请长度（对齐填充）：声明长度只须被容纳。
        assert_eq!(parse_header(&header(4096), 4104).unwrap(), 4096);
    }

    #[test]
    fn header_rejects_malformed() {
        let mut bad_magic = header(8);
        bad_magic[0] ^= 0xff;
        assert!(parse_header(&bad_magic, 8).is_err());

        let mut bad_version = header(8);
        bad_version[8] = 2;
        assert!(parse_header(&bad_version, 8).is_err());

        // 声明长度大于可用数据区才是截断；声明小于可用数据区是合法的对齐填充。
        assert!(parse_header(&header(9), 8).is_err());
        assert!(parse_header(&header(u64::MAX), 8).is_err());
    }

    #[test]
    fn short_buffer_is_rejected_before_reading() {
        // size < HEADER_LEN 时不应解引用 data；传空指针也安全。
        assert!(copy_payload(ptr::null(), 0).is_err());
        assert!(copy_payload(ptr::null(), HEADER_LEN - 1).is_err());
    }

    /// 只走 HGLOBAL 的编码/解码，不碰剪贴板 API（可安全运行在桌面会话里）。
    #[test]
    fn hglobal_round_trip() {
        let big = vec![0xA5u8; 64 * 1024];
        for payload in [&b""[..], &b"hello"[..], &big[..]] {
            let block = prepare(payload).unwrap();
            let size = unsafe { GlobalSize(block.handle()) };
            assert!(size >= HEADER_LEN + payload.len());
            let ptr = unsafe { GlobalLock(block.handle()) } as *const u8;
            assert!(!ptr.is_null());
            let decoded = copy_payload(ptr, size).unwrap();
            unsafe {
                GlobalUnlock(block.handle());
            }
            assert_eq!(decoded, payload);
        }
    }

    #[test]
    fn hglobal_accepts_padding_and_rejects_truncation() {
        // 模拟 GlobalSize 的对齐填充：申请 20 + 3 + 2，头部声明 3，尾部 2 字节填充。
        let total = HEADER_LEN + 3 + 2;
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, total) };
        assert!(!handle.is_null());
        let ptr = unsafe { GlobalLock(handle) } as *mut u8;
        assert!(!ptr.is_null());
        let mut hdr = header(3);
        unsafe {
            ptr::copy_nonoverlapping(hdr.as_ptr(), ptr, HEADER_LEN);
            ptr::copy_nonoverlapping(b"abc".as_ptr(), ptr.add(HEADER_LEN), 3);
            ptr::write_bytes(ptr.add(HEADER_LEN + 3), 0xEE, 2);
        }
        let size = unsafe { GlobalSize(handle) };
        assert_eq!(copy_payload(ptr as *const u8, size).unwrap(), b"abc");

        // 声明 5 字节但数据区只有 3 字节 → 截断错误。
        hdr[12..20].copy_from_slice(&5u64.to_le_bytes());
        unsafe {
            ptr::copy_nonoverlapping(hdr.as_ptr(), ptr, HEADER_LEN);
        }
        assert!(copy_payload(ptr as *const u8, HEADER_LEN + 3).is_err());

        unsafe {
            GlobalUnlock(handle);
            GlobalFree(handle);
        }
    }
}
