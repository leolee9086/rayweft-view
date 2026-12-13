//! 最终颜色仅在积分完成后交给独立 OIDN 进程。PFM 保持浮点 HDR，临时目录隔离并发实例。
use anyhow::{Context, Result, ensure};
use std::io::{BufRead, BufReader, Read, Write};
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Device {
    #[default]
    Cuda,
    Cpu,
}

pub fn filter(
    mut data: Vec<f32>,
    [w, h]: [u32; 2],
    directory: &std::path::Path,
    device: Device,
    tiled: bool,
) -> Result<(Vec<f32>, &'static str)> {
    let start = std::time::Instant::now();
    let exe = std::env::current_exe()?
        .parent()
        .context("程序目录缺失")?
        .join("plugins/oidn/oidnDenoise.exe");
    ensure!(exe.is_file(), "未安装 OIDN，请解压完整包或关闭最终降噪");
    let tmp = tempfile::tempdir_in(directory)?;
    let stride = w as usize * 3;
    {
        let mut out =
            std::io::BufWriter::new(std::fs::File::create_new(tmp.path().join("source.pfm"))?);
        writeln!(out, "PF\n{w} {h}\n-1.0")?;
        for row in data.chunks_exact(stride).rev() {
            out.write_all(bytemuck::cast_slice(row))?;
        }
        out.flush()?;
    }
    // 失败时使用独立输出名，永不消费上一次尝试留下的部分像素。
    let run = |backend: &str, data: &mut [f32]| -> Result<()> {
        let out = format!("result-{backend}.pfm");
        let mut cmd = std::process::Command::new(&exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        // 分块时不可逐块自动估计亮度；统一 HDR 输入标尺，防止局部增益跳变。
        if tiled {
            cmd.args(["--input_scale", "1"]);
        }
        let result = cmd
            .current_dir(tmp.path())
            .args([
                "--device",
                backend,
                "--filter",
                "RT",
                "--hdr",
                "source.pfm",
                "--quality",
                "high",
                "--output",
                &out,
            ])
            .output()?;
        ensure!(
            result.status.success(),
            "OIDN {backend} 失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
        let mut src = BufReader::new(std::fs::File::open(tmp.path().join(out))?);
        let mut header = String::new();
        for _ in 0..3 {
            src.read_line(&mut header)?;
        }
        let fields: Vec<_> = header.split_whitespace().collect();
        ensure!(
            fields.len() == 4
                && fields[0] == "PF"
                && fields[1].parse::<u32>()? == w
                && fields[2].parse::<u32>()? == h
                && fields[3].parse::<f32>()? == -1.,
            "OIDN 输出格式不符"
        );
        for row in data.chunks_exact_mut(stride).rev() {
            src.read_exact(bytemuck::cast_slice_mut(row))?;
        }
        ensure!(data.iter().all(|v| v.is_finite()), "降噪产生无效像素");
        Ok(())
    };
    // 选择后端只影响最终降噪，不能隐式改变渲染设备或替换用户选择。
    let (backend, label) = match device {
        Device::Cuda => ("cuda", "CUDA"),
        Device::Cpu => ("cpu", "CPU"),
    };
    run(backend, &mut data)?;
    println!(
        "oidn_backend={label} oidn_total_ms={:.2}",
        start.elapsed().as_secs_f64() * 1000.
    );
    Ok((data, label))
}
