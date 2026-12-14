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
    data: Vec<f32>,
    size: [u32; 2],
    directory: &std::path::Path,
    device: Device,
    tiled: bool,
) -> Result<(Vec<f32>, &'static str)> {
    filter_guided(data, size, directory, device, tiled, None)
}
fn filter_guided(
    mut data: Vec<f32>,
    [w, h]: [u32; 2],
    directory: &std::path::Path,
    device: Device,
    tiled: bool,
    guides: Option<&std::path::Path>,
) -> Result<(Vec<f32>, &'static str)> {
    let start = std::time::Instant::now();
    let exe = std::env::current_exe()?
        .parent()
        .context("程序目录缺失")?
        .join("plugins/oidn/oidnDenoise.exe");
    ensure!(exe.is_file(), "未安装 OIDN，请解压完整包或关闭最终降噪");
    let tmp = tempfile::tempdir_in(directory)?;
    let stride = w as usize * 3;
    let write = |name: &str, data: &[f32]| -> Result<()> {
        ensure!(
            data.len() == stride * h as usize && data.iter().all(|v| v.is_finite()),
            "非法浮点图像 {name}"
        );
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(tmp.path().join(name))?);
        writeln!(out, "PF\n{w} {h}\n-1.0")?;
        for row in data.chunks_exact(stride).rev() {
            out.write_all(bytemuck::cast_slice(row))?;
        }
        out.flush()?;
        Ok(())
    };
    write("source.pfm", &data)?;
    if let Some(root) = guides {
        for (name, min) in [("albedo", 0.), ("normal", -1.)] {
            let aux = image::open(root.join(format!("guide-{name}.exr")))?.into_rgb32f();
            ensure!(
                aux.dimensions() == (w, h) && aux.as_raw().iter().all(|x| (min..=1.).contains(x)),
                "引导尺寸或数值范围错误：{name}"
            );
            write(&format!("{name}.pfm"), aux.as_raw())?;
        }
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
        // 这些是抖动采样的均值，不能宣称无噪声。
        if guides.is_some() {
            cmd.args(["--alb", "albedo.pfm", "--nrm", "normal.pfm"]);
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

/// 从已保存的线性 Film 显影，不重新采样，不改写源 EXR。仅在显示副本使用测光。
pub fn develop(
    source: &std::path::Path,
    out: &std::path::Path,
    ev: Option<f32>,
    guided: bool,
) -> Result<()> {
    use image::{DynamicImage, ImageFormat, Rgb32FImage};
    let reader = image::ImageReader::open(source)?.with_guessed_format()?;
    ensure!(
        reader.format() == Some(ImageFormat::OpenExr),
        "请输入线性 RGB EXR"
    );
    let raw = reader.decode()?.into_rgb32f();
    let (w, h) = raw.dimensions();
    ensure!(
        raw.as_raw().iter().all(|v| v.is_finite()),
        "输入包含非有限值"
    );
    let gain = ev.map_or_else(|| meter(raw.as_raw()), f32::exp2);
    ensure!(gain.is_finite() && gain > 0., "曝光超出有效范围");
    std::fs::create_dir(out).context("请指定不存在的新显影目录")?;
    let start = std::time::Instant::now();
    let guides = if guided {
        Some(source.parent().context("源目录缺失")?)
    } else {
        None
    };
    let (pixels, backend) = filter_guided(
        raw.as_raw().clone(),
        [w, h],
        out,
        Device::Cuda,
        false,
        guides,
    )?;
    let denoise_ms = start.elapsed().as_secs_f64() * 1000.;
    let filtered = Rgb32FImage::from_raw(w, h, pixels).context("降噪画幅不符")?;
    let publish = |image: DynamicImage, name: &str, format: ImageFormat| -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(out)?;
        image.write_to(tmp.as_file_mut(), format)?;
        tmp.persist_noclobber(out.join(name))?;
        Ok(())
    };
    for (name, im) in [("raw.png", &raw), ("final.png", &filtered)] {
        let display = image::RgbImage::from_fn(w, h, |x, y| {
            let p = im[(x, y)].0;
            // 两幅图共用同一个增益和白点，绝不对滤波结果重新测光。
            let s = f64::from(luma(&p).max(0.)) * f64::from(gain);
            let k = f64::from(gain) * (1. + s / 9.) / (1. + s);
            image::Rgb(p.map(|v| crate::photography::srgb((f64::from(v) * k) as f32)))
        });
        publish(DynamicImage::ImageRgb8(display), name, ImageFormat::Png)?;
    }
    publish(
        DynamicImage::ImageRgb32F(filtered),
        "denoised.exr",
        ImageFormat::OpenExr,
    )?;
    let info = serde_json::json!({"source":source,"size":[w,h],"backend":backend,"filter":"OIDN RT HDR high","guides":guided,"denoise_ms":denoise_ms,"display_ev":gain.log2(),"gain":gain,"auto":ev.is_none(),"white_point":3.0});
    std::fs::write(out.join("develop.json"), serde_json::to_vec_pretty(&info)?)?;
    println!("{info}");
    Ok(())
}

fn luma(p: &[f32]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

// 与前期 RTXDI 稳态观看实验相同：以原图 80–95 分位区间的亮度为曝光依据。
fn meter(rgb: &[f32]) -> f32 {
    let mut bins = [0u64; 257];
    for p in rgb.chunks_exact(3) {
        let t = ((luma(p).max(0.).log2() + 10.) / 14.).clamp(0., 1.) * 255.;
        let i = t as usize;
        let w = (t.fract() * 64.) as u64;
        bins[i] += 64 - w;
        bins[i + 1] += w;
    }
    let n = bins.iter().sum::<u64>() as f64;
    let (mut cdf, mut sum, mut weight) = (0., 0., 0.);
    for (i, count) in bins.into_iter().enumerate() {
        let w = count as f64;
        if cdf + w >= 0.8 * n && cdf <= 0.95 * n {
            sum += w * (14. * i as f64 / 256. - 10.).exp2();
            weight += w;
        }
        cdf += w;
    }
    0.5 / (sum / weight).clamp(0.002, 0.2) as f32
}
