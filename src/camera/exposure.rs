//! 机位曝光数据。View 只保存用户参数；物理光圈/快门/ISO 在这里折算为 EV100，
//! 自动模式的曝光量由引擎测光加补偿决定，不在这里求值。
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 曝光决定方式。序列化为 snake_case，旧文件缺省为手动。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExposureMode {
    /// 直接使用 EV100。
    #[default]
    Manual,
    /// 由光圈、快门时间与 ISO 换算 EV100。
    Physical,
    /// 由引擎测光并按补偿档数调整，正值变亮。
    Auto,
}

impl ExposureMode {
    /// USD 自定义属性使用的稳定拼写，与 serde 的 snake_case 一致。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Physical => "physical",
            Self::Auto => "auto",
        }
    }
}

impl std::str::FromStr for ExposureMode {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "manual" => Ok(Self::Manual),
            "physical" => Ok(Self::Physical),
            "auto" => Ok(Self::Auto),
            _ => anyhow::bail!("未知曝光模式 {value}"),
        }
    }
}

/// 一个机位的曝光设置。字段全部参与校验与持久化，不随模式丢弃未用参数，
/// 这样切换模式时不会丢失已经调好的光圈、快门或 ISO。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Exposure {
    /// 曝光模式。
    pub mode: ExposureMode,
    /// 手动模式的 EV100；自动模式仅作记录，不参与测光。
    pub ev100: f32,
    /// 物理模式的光圈 f 值（焦距 / 入瞳直径）。
    pub aperture: f32,
    /// 物理模式的快门开启时间（秒）。
    pub shutter_seconds: f32,
    /// 物理模式的 ISO 感光度。
    pub iso: f32,
    /// 自动曝光补偿档数（EV）：正值更亮，负值更暗。
    pub compensation: f32,
}

impl Default for Exposure {
    /// 旧文件没有曝光数据时沿用的手动 EV0，以及各物理参数的初始值。
    fn default() -> Self {
        Self {
            mode: ExposureMode::Manual,
            ev100: 0.0,
            aperture: 8.0,
            shutter_seconds: 1.0 / 125.0,
            iso: 100.0,
            compensation: 0.0,
        }
    }
}

impl Exposure {
    pub const EV100_MIN: f32 = -20.0;
    pub const EV100_MAX: f32 = 40.0;
    pub const APERTURE_MIN: f32 = 0.5;
    pub const APERTURE_MAX: f32 = 1024.0;
    pub const SHUTTER_SECONDS_MIN: f32 = 1e-6;
    pub const SHUTTER_SECONDS_MAX: f32 = 3600.0;
    pub const ISO_MIN: f32 = 1.0;
    pub const ISO_MAX: f32 = 1_000_000.0;
    pub const COMPENSATION_MIN: f32 = -10.0;
    pub const COMPENSATION_MAX: f32 = 10.0;
    pub const EV100_RANGE: std::ops::RangeInclusive<f32> = Self::EV100_MIN..=Self::EV100_MAX;
    pub const APERTURE_RANGE: std::ops::RangeInclusive<f32> =
        Self::APERTURE_MIN..=Self::APERTURE_MAX;
    pub const SHUTTER_SECONDS_RANGE: std::ops::RangeInclusive<f32> =
        Self::SHUTTER_SECONDS_MIN..=Self::SHUTTER_SECONDS_MAX;
    pub const ISO_RANGE: std::ops::RangeInclusive<f32> = Self::ISO_MIN..=Self::ISO_MAX;
    pub const COMPENSATION_RANGE: std::ops::RangeInclusive<f32> =
        Self::COMPENSATION_MIN..=Self::COMPENSATION_MAX;
    /// 自动曝光交给引擎时的 EV100 下限与上限，覆盖 ThreeRT 直方图默认的 log2 亮度 -10..20。
    pub const AUTO_MIN_EV100: f32 = -10.0;
    pub const AUTO_MAX_EV100: f32 = 20.0;

    /// 校验所有保存的数值：必须有限且在可用范围内。
    pub fn validate(self) -> Result<Self> {
        ensure!(
            self.ev100.is_finite() && Self::EV100_RANGE.contains(&self.ev100),
            "EV100 必须在 {} 至 {} 之间",
            Self::EV100_MIN,
            Self::EV100_MAX
        );
        ensure!(
            self.aperture.is_finite() && Self::APERTURE_RANGE.contains(&self.aperture),
            "光圈 f 值必须在 {} 至 {} 之间",
            Self::APERTURE_MIN,
            Self::APERTURE_MAX
        );
        ensure!(
            self.shutter_seconds.is_finite()
                && Self::SHUTTER_SECONDS_RANGE.contains(&self.shutter_seconds),
            "快门时间必须在 {} 至 {} 秒之间",
            Self::SHUTTER_SECONDS_MIN,
            Self::SHUTTER_SECONDS_MAX
        );
        ensure!(
            self.iso.is_finite() && Self::ISO_RANGE.contains(&self.iso),
            "ISO 必须在 {} 至 {} 之间",
            Self::ISO_MIN,
            Self::ISO_MAX
        );
        ensure!(
            self.compensation.is_finite() && Self::COMPENSATION_RANGE.contains(&self.compensation),
            "曝光补偿必须在 {} 至 {} 档之间",
            Self::COMPENSATION_MIN,
            Self::COMPENSATION_MAX
        );
        Ok(self)
    }

    /// 交给手动曝光入口的 EV100。
    ///
    /// - `Manual` 直接取 `ev100`；
    /// - `Physical` 按 `log2(N² / t × 100 / ISO)` 由光圈、快门秒数与 ISO 换算；
    /// - `Auto` 没有固定 EV100：曝光量只由引擎测光加 `compensation` 决定（正值变亮）。
    ///   这里返回保存的 `ev100` 字段，仅作占位；渲染入口必须按 `mode` 区分，不能把它当作自动曝光值。
    pub fn manual_ev100(self) -> f32 {
        match self.mode {
            ExposureMode::Manual | ExposureMode::Auto => self.ev100,
            ExposureMode::Physical => {
                (self.aperture.powi(2) / self.shutter_seconds * 100.0 / self.iso).log2()
            }
        }
    }
}
