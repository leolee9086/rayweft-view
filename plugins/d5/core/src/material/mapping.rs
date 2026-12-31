//! D5 参数 → 光纬 `Settings` 与 8 个贴图槽。
//!
//! 槽位顺序与 `rayweft_material_api::CHANNELS` 一致：0 基础色、1 法线、2 粗糙度（G 通道）、
//! 3 金属度（B 通道）、4 自发光、5 AO（R 通道）、6 透射（R 通道）、7 高光（R 通道）；
//! 高度图单独走 `Material::height_map`。D5 的单通道贴图是灰度图（R=G=B），按哪个通道采样都一致。
//! 6 号槽没有 D5 贴图：D5 的玻璃是标量标识，见下面 `transmission` 那段。
//!
//! 光纬是 `标量 × 贴图`：有贴图而 D5 没给标量时，标量缺省取 1，不能让默认的 0 把贴图乘没。

use super::params::Params;
use super::texture::{self, Ops, pixel_ops};
use crate::{Archive, Asset, Material, Settings};

const BASE: usize = 0;
const NORMAL: usize = 1;
const ROUGHNESS: usize = 2;
const METALLIC: usize = 3;
const EMISSIVE: usize = 4;
const AO: usize = 5;
const SPECULAR: usize = 7;

/// D5 里有、光纬材质没有对应字段的开关型效果；打开时告警（每条材质只汇总一次）。
const UNMAPPED_FLAGS: [(&str, &str); 4] = [
    ("EnableCaustics", "焦散"),
    ("Use_HexTiling", "六边形平铺"),
    ("ChamferEnbale", "边缘倒角"),
    ("EmissiveTempEnable", "自发光色温"),
];
/// 同理，但以参数存在为准（水体、地形草、次表面等材质族的效果参数）。
const UNMAPPED_PARAMS: [(&str, &str); 7] = [
    ("Wave Speed", "水面波动"),
    ("Depth", "水体深度"),
    ("CustomTexBlend", "地形混合"),
    ("GrassHeight", "草地高度"),
    ("sscolor2", "次表面颜色"),
    ("ScatteringColor", "散射颜色"),
    ("Trans", "半透"),
];

/// 主参数集优先，次参数集（`matInfo2`）只补主参数集缺失的项。
pub(super) fn material(
    archive: &mut Archive,
    asset: &mut Asset,
    base: &str,
    name: String,
    primary: &Params,
    secondary: &Params,
) -> Material {
    let scalar = |keys: &[&str]| primary.scalar(keys).or_else(|| secondary.scalar(keys));
    let color = |keys: &[&str]| primary.color(keys).or_else(|| secondary.color(keys));
    let flag = |keys: &[&str]| primary.flag(keys).or_else(|| secondary.flag(keys));
    let map = |keys: &[&str]| -> Option<String> {
        primary
            .texture(keys)
            .or_else(|| secondary.texture(keys))
            .map(str::to_owned)
    };

    // 先把贴图资源名取出来，再按它们是否真的加载成功决定标量的缺省值。
    let diffuse = map(&[
        "Diffuse Map",
        "DiffuseLandscape Map",
        "Base Color Map",
        "Albedo Map",
    ]);
    let opacity = map(&["OpacityMap", "Opacity Map"]);
    let normal = map(&["Normal Map One", "Normal Map", "Normal Map 1"]);
    let roughness = map(&["Roughness Map", "Roughness Map One"]);
    let metallic = map(&["MetallicMap", "Metallic Map", "Metallic Map One"]);
    let emissive = map(&["EmissiveMask", "Emissive Map", "Emissive Mask"]);
    let ao = map(&["AOMap", "AO Map", "Occlusion Map"]);
    let specular = map(&["SpecularMap", "Specular Map"]);
    let height = map(&["Height Map", "HeightMap", "Displacement Map"]);

    let default = Settings::default();
    let mut settings = Settings::default();
    let mut maps: [Option<usize>; 8] = [None; 8];

    // 基础色 + 不透明度：D5 常把 Opacity Map 指向同一张 RGBA 图；另给灰度图时把它的亮度并进基础色 alpha。
    let base_ops = pixel_ops(
        true,
        flag(&["IsInverted_D"]).unwrap_or(false),
        flag(&["DiffuseMap_GammaMode"]),
    );
    let opacity_ops = pixel_ops(
        false,
        flag(&["IsInverted_T"]).unwrap_or(false),
        flag(&["OpacityMap_GammaMode"]),
    );
    let what = format!("材质「{name}」的基础色贴图");
    maps[BASE] = match (diffuse.as_deref(), opacity.as_deref()) {
        (None, None) => None,
        (Some(diffuse), None) => texture::texture(archive, asset, base, diffuse, &what, base_ops),
        (Some(diffuse), Some(opacity))
            if texture::locate(archive, base, diffuse)
                == texture::locate(archive, base, opacity) =>
        {
            texture::texture(archive, asset, base, diffuse, &what, base_ops)
        }
        (diffuse, Some(opacity)) => texture::composite(
            archive,
            asset,
            base,
            diffuse,
            opacity,
            &what,
            base_ops,
            opacity_ops,
        ),
    };
    if opacity.is_some() {
        // 不透明度来自贴图 alpha：负阈值表示连续 alpha（D5 没有裁剪/混合开关，灰度遮罩按连续透明度解释）。
        settings.cutoff = -1.;
    }

    maps[NORMAL] = slot(
        archive,
        asset,
        base,
        &name,
        "法线",
        normal.as_deref(),
        pixel_ops(false, false, flag(&["NormalMap_GammaMode"])),
    );
    if maps[NORMAL].is_some() && flag(&["IsInverted_N"]).unwrap_or(false) {
        asset.warnings.push(format!(
            "材质「{name}」的法线贴图带 IsInverted_N：D5 的翻转语义没有公开定义，按原样导入"
        ));
    }
    maps[ROUGHNESS] = slot(
        archive,
        asset,
        base,
        &name,
        "粗糙度",
        roughness.as_deref(),
        pixel_ops(
            false,
            flag(&["IsInverted_R"]).unwrap_or(false),
            flag(&["RoughnessMap_GammaMode"]),
        ),
    );
    maps[METALLIC] = slot(
        archive,
        asset,
        base,
        &name,
        "金属度",
        metallic.as_deref(),
        pixel_ops(
            false,
            flag(&["IsInverted_M"]).unwrap_or(false),
            flag(&["MetallicMap_GammaMode"]),
        ),
    );
    maps[EMISSIVE] = slot(
        archive,
        asset,
        base,
        &name,
        "自发光",
        emissive.as_deref(),
        pixel_ops(
            true,
            flag(&["IsInverted_EM"]).unwrap_or(false),
            flag(&["EmissiveMap_GammaMode"]),
        ),
    );
    maps[AO] = slot(
        archive,
        asset,
        base,
        &name,
        "AO",
        ao.as_deref(),
        pixel_ops(
            false,
            flag(&["IsInverted_A"]).unwrap_or(false),
            flag(&["AOMap_GammaMode"]),
        ),
    );
    maps[SPECULAR] = slot(
        archive,
        asset,
        base,
        &name,
        "高光",
        specular.as_deref(),
        pixel_ops(
            false,
            flag(&["IsInverted_S"]).unwrap_or(false),
            flag(&["SpecularMap_GammaMode"]),
        ),
    );
    let height_map = slot(
        archive,
        asset,
        base,
        &name,
        "高度",
        height.as_deref(),
        pixel_ops(
            false,
            flag(&["IsInverted_H"]).unwrap_or(false),
            flag(&["HeightMap_GammaMode"]),
        ),
    );

    // 数值参数。贴图在而 D5 没给标量时缺省取 1：光纬是 标量 × 贴图，缺省的 0 会把贴图乘没。
    let strength = scalar(&["DiffuseColorStrength"]).unwrap_or(1.).max(0.);
    if let Some(c) = color(&["Diffuse (Color)", "Base Color"]) {
        settings.base = [
            c[0].max(0.) * strength,
            c[1].max(0.) * strength,
            c[2].max(0.) * strength,
            1.,
        ];
    }
    // D5 的 Diffuse (Color) 的 alpha 只是占位（真实素材里常为 0），不透明度另有 Opacity 参数。
    settings.base[3] = scalar(&["Opacity", "Opacity Intensity"])
        .unwrap_or(1.)
        .clamp(0., 1.);
    settings.metal = scalar(&["Metallic"])
        .unwrap_or(if maps[METALLIC].is_some() {
            1.
        } else {
            default.metal
        })
        .clamp(0., 1.);
    settings.rough = scalar(&["Roughness Map (opacity)", "Roughness"])
        .unwrap_or(if maps[ROUGHNESS].is_some() {
            1.
        } else {
            default.rough
        })
        .clamp(0., 1.);
    settings.spec = scalar(&["Specular"])
        .unwrap_or(if maps[SPECULAR].is_some() {
            1.
        } else {
            default.spec
        })
        .clamp(0., 1.);
    settings.normal = scalar(&["Normal Map (opacity)", "Normal Map Opacity"]).unwrap_or(
        if maps[NORMAL].is_some() {
            1.
        } else {
            default.normal
        },
    );
    settings.ao = scalar(&["AoIntensity", "AOIntensity", "AO Intensity"])
        .unwrap_or(if maps[AO].is_some() { 1. } else { default.ao })
        .clamp(0., 2.);

    // 自发光：EmissiveSwitcher 关着时不点亮（D5 的 Light 参数在关闭时也常是 1）。
    let emissive_on = flag(&["EmissiveSwitcher"]).unwrap_or(false);
    if let Some(c) = color(&["Emissive Color", "EmissiveColor"]) {
        settings.emission = [c[0].max(0.), c[1].max(0.), c[2].max(0.)];
    } else if emissive_on {
        settings.emission = [settings.base[0], settings.base[1], settings.base[2]];
    }
    if emissive_on {
        settings.intensity = scalar(&["Light", "Emissive Intensity"])
            .unwrap_or(1.)
            .max(0.);
    }

    // 玻璃：D5 用 Refraction / ThinGlassEnable / EnableCaustics 标量标识玻璃族（没有独立贴图槽），
    // 对应到光纬的 transmission + ior + thin（与 glTF 的 transmission/ior、UsdPreviewSurface 的 ior 同义）。
    let refraction = scalar(&["Refraction"]);
    let thin = flag(&["ThinGlassEnable"]).unwrap_or(false);
    let caustics = flag(&["EnableCaustics"]).unwrap_or(false);
    if refraction.is_some() || thin || caustics {
        settings.transmission = 1.;
        settings.thin = thin;
        if let Some(ior) = refraction {
            settings.ior = ior.clamp(1., 3.);
        }
    }

    settings.coat = scalar(&["Clear Coat"])
        .unwrap_or(default.coat)
        .clamp(0., 1.);
    if let Some(rough) = scalar(&["Clear Coat Roughness"]) {
        settings.coat_rough = rough.clamp(0., 1.);
    } else if settings.coat > 0. {
        settings.coat_rough = settings.rough;
    }

    // UV：光纬整套材质只有一组 UV 变换，取基础色贴图用的那组（Local_UV_D 打开时是 *_D，否则是共用值）。
    let local = flag(&["Local_UV_D"]).unwrap_or(false)
        && ["Utiling_D", "Vtiling_D", "Xmove_D", "Ymove_D", "UVAngle_D"]
            .iter()
            .any(|key| primary.has(&[key]));
    let uv = |key: &str| -> Option<f32> {
        if local {
            let local_key = format!("{key}_D");
            if let Some(value) = primary.scalar(&[local_key.as_str()]) {
                return Some(value);
            }
        }
        primary.scalar(&[key])
    };
    settings.repeat = [
        uv("Utiling").filter(|v| *v != 0.).unwrap_or(1.),
        uv("Vtiling").filter(|v| *v != 0.).unwrap_or(1.),
    ];
    settings.offset = [
        uv("Xmove").or_else(|| uv("Umove")).unwrap_or(0.),
        uv("Ymove").or_else(|| uv("Vmove")).unwrap_or(0.),
    ];
    settings.degrees = uv("UVAngle").unwrap_or(0.);

    // 其余槽位若打开了自己的本地 UV 且与选中的那组不同，光纬还原不了：明确告警。
    let mut own_uv = Vec::new();
    for (suffix, label) in [
        ("N", "法线"),
        ("R", "粗糙度"),
        ("M", "金属度"),
        ("S", "高光"),
        ("A", "AO"),
        ("T", "不透明度"),
        ("EM", "自发光"),
    ] {
        let switch = format!("Local_UV_{suffix}");
        if !primary.flag(&[switch.as_str()]).unwrap_or(false) {
            continue;
        }
        let local_value = |key: &str| -> Option<f32> {
            let key = format!("{key}_{suffix}");
            primary.scalar(&[key.as_str()])
        };
        let repeat = [local_value("Utiling"), local_value("Vtiling")];
        let offset = [local_value("Xmove"), local_value("Ymove")];
        let degrees = local_value("UVAngle");
        let differs = repeat
            .iter()
            .zip(settings.repeat)
            .any(|(own, chosen)| own.is_some_and(|own| (own - chosen).abs() > 1e-4))
            || offset
                .iter()
                .zip(settings.offset)
                .any(|(own, chosen)| own.is_some_and(|own| (own - chosen).abs() > 1e-4))
            || degrees.is_some_and(|own| (own - settings.degrees).abs() > 1e-4);
        if differs {
            own_uv.push(label);
        }
    }
    if !own_uv.is_empty() {
        asset.warnings.push(format!(
            "材质「{name}」的{}贴图用独立的 UV 变换，光纬整套材质只有一组 UV，已按基础色贴图那组导入",
            own_uv.join("、")
        ));
    }

    // 置换：D5 的 Height Ratio 是相对量，不是米制峰谷幅度：保留高度图、把高度源指向它，幅度不猜（保持 0）。
    if height_map.is_some() {
        let ratio = scalar(&["Height Ratio"]).unwrap_or(0.);
        settings.height = 0.;
        settings.height_map = true;
        asset.warnings.push(format!(
            "材质「{name}」保留了高度贴图但未开启置换：D5 的 Height Ratio={ratio} 不是米制峰谷幅度"
        ));
    }

    // D5 材质族里光纬没有对应字段的效果：汇总成一条告警，不静默丢掉。
    let mut unmapped: Vec<&str> = Vec::new();
    for (key, label) in UNMAPPED_FLAGS {
        if flag(&[key]).unwrap_or(false) {
            unmapped.push(label);
        }
    }
    for (key, label) in UNMAPPED_PARAMS {
        if primary.has(&[key]) || secondary.has(&[key]) {
            unmapped.push(label);
        }
    }
    if settings.transmission > 0. && primary.has(&["GlassThickness"]) {
        unmapped.push("玻璃厚度");
    }
    if primary.has_prefix("SSS") || secondary.has_prefix("SSS") {
        unmapped.push("次表面散射");
    }
    if !unmapped.is_empty() {
        asset.warnings.push(format!(
            "材质「{name}」有光纬材质没有对应字段的 D5 特性（{}），按普通 PBR 近似",
            unmapped.join("、")
        ));
    }

    Material {
        name,
        settings,
        maps,
        height_map,
    }
}

#[allow(clippy::too_many_arguments)]
fn slot(
    archive: &mut Archive,
    asset: &mut Asset,
    base: &str,
    name: &str,
    label: &str,
    resource: Option<&str>,
    ops: Ops,
) -> Option<usize> {
    let resource = resource?;
    let what = format!("材质「{name}」的{label}贴图");
    texture::texture(archive, asset, base, resource, &what, ops)
}
