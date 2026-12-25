//! 读取器本机桥。只借用一次调用期间固定的数组，所有内存仍由调用方释放。
use std::{panic::catch_unwind, slice};

/// # Safety
/// 输入分别是连续的二维双精度坐标和环长，输出可写 capacity 个 i32。
/// 三段内存互不重叠，元素数均不超过 i32::MAX，调用者为 x64 的固定数组。
#[unsafe(no_mangle)]
unsafe extern "C" fn rayweft_triangulate(
    points: *const [f64; 2],
    count: i32,
    lengths: *const i32,
    rings: i32,
    output: *mut u32,
    capacity: i32,
) -> i32 {
    if count < 3
        || rings < 1
        || capacity < 3
        || points.is_null()
        || lengths.is_null()
        || output.is_null()
    {
        return -1;
    }
    catch_unwind(|| {
        // SAFETY: 长度已检查正值，x64 上总字节数不溢出，生命周期不超出本次调用。
        let (xy, sizes) = unsafe {
            (
                slice::from_raw_parts(points, count as usize),
                slice::from_raw_parts(lengths, rings as usize),
            )
        };
        let sizes: Vec<_> = sizes.iter().map(|&n| n as usize).collect();
        let Ok(indices) = super::triangles(xy, &sizes) else {
            return -2;
        };
        if indices.len() > capacity as usize {
            return -3;
        }
        // SAFETY: 已按调用方提供的容量检查，源为本次调用中新分配的数组。
        unsafe {
            output.copy_from_nonoverlapping(indices.as_ptr(), indices.len());
        }
        indices.len() as i32
    })
    .unwrap_or(-4)
}
