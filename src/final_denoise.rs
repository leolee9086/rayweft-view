//! 最终颜色仅在积分完成后交给独立 OIDN CPU 进程。PFM 保持浮点 HDR，临时目录隔离并发实例。
use anyhow::{Context, Result, ensure};
use std::io::{BufRead, BufReader, Read, Write};
pub fn filter(
    mut data: Vec<f32>,
    [w, h]: [u32; 2],
    directory: &std::path::Path,
) -> Result<Vec<f32>> {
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
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let result = cmd
        .current_dir(tmp.path())
        .args([
            "--device",
            "cpu",
            "--filter",
            "RT",
            "--hdr",
            "source.pfm",
            "--quality",
            "high",
            "--output",
            "result.pfm",
        ])
        .output()?;
    ensure!(
        result.status.success(),
        "OIDN失败：{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut src = BufReader::new(std::fs::File::open(tmp.path().join("result.pfm"))?);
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
    Ok(data)
}
