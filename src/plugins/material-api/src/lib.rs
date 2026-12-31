//! 外围插件只依赖此契约。快照不可变，命令携带文档代次，索引仅在本代次有效。
pub mod generation;
use std::sync::Arc;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Factors {
    pub color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Settings {
    pub base: [f32; 4],
    pub metal: f32,
    pub rough: f32,
    pub spec: f32,
    pub normal: f32,
    pub ao: f32,
    pub emission: [f32; 3],
    pub intensity: f32,
    pub transmission: f32,
    pub ior: f32,
    pub thin: bool,
    pub double: bool,
    pub cutoff: f32,
    pub coat: f32,
    pub coat_rough: f32,
    pub repeat: [f32; 2],
    pub offset: [f32; 2],
    pub degrees: f32,
    pub planar: bool,
    /// 真实几何高度置换的峰谷幅度（米）。0 = 关闭。由宿主细分并移动顶点，不改着色器。
    #[serde(default)]
    pub height: f32,
    /// 置换细分：每条边分成 2^height_refine 段（0..=3）。只在置换设置变化时重算。
    #[serde(default = "default_refine", deserialize_with = "de_refine")]
    pub height_refine: u32,
    /// 高度源：false = 基础色（贴图或常数）的亮度；true = 专用高度图（红通道）。
    #[serde(default)]
    pub height_map: bool,
}
fn default_refine() -> u32 {
    1
}
/// 材质文件把数值参数统一写成 double：整数也按 double 读回。
fn de_refine<'de, D>(d: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = <f64 as serde::Deserialize>::deserialize(d)?;
    Ok(if v.is_finite() {
        v.round().clamp(0., MAX_REFINE as f64) as u32
    } else {
        1
    })
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            base: [1.; 4],
            metal: 0.,
            rough: 0.6,
            spec: 0.5,
            normal: 1.,
            ao: 1.,
            emission: [1.; 3],
            intensity: 0.,
            transmission: 0.,
            ior: 1.5,
            thin: false,
            double: true,
            cutoff: 0.,
            coat: 0.,
            coat_rough: 0.15,
            repeat: [1.; 2],
            offset: [0.; 2],
            degrees: 0.,
            planar: false,
            height: 0.,
            height_refine: 1,
            height_map: false,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Recipe {
    pub settings: Settings,
    pub maps: [Option<Arc<image::RgbaImage>>; 8],
    /// 专用高度图，随场景和材质保存，只供几何置换取样，不占着色器贴图槽。
    pub height_map: Option<Arc<image::RgbaImage>>,
}
pub const CHANNELS: [&str; 8] = [
    "基础色",
    "法线",
    "粗糙度 · G",
    "金属度 · B",
    "自发光",
    "AO · R",
    "透射 · R",
    "高光 · R",
];
/// 高度图走既有贴图选择通道的第 9 个槽（0..=7 是着色器贴图，8 只给置换取样）。
pub const HEIGHT_SLOT: usize = 8;
/// 置换细分的上限（每条边 2^3 = 8 段）。
pub const MAX_REFINE: u32 = 3;
pub struct Entry {
    pub recipe: Recipe,
    pub changed: bool,
    pub name: String,
    pub value: Factors,
    pub original: Factors,
    pub albedo: Option<String>,
}
pub struct Snapshot {
    pub document: u64,
    pub enabled: bool,
    pub entries: Vec<Entry>,
    /// 高度置换未能生效的原因（预算、缺少法线、不支持的几何）；没有问题时为 None。
    pub height_note: Option<String>,
}
impl Settings {
    /// 仅在首次点亮时提供起始能量，换图不应覆盖已经调好的值。
    pub fn light_up(&mut self, power: f32) {
        if self.intensity == 0. {
            self.intensity = power;
        }
        if self.emission == [0.; 3] {
            self.emission = [1.; 3];
        }
    }
}
pub enum Edit {
    Emission(usize, [f32; 3], f32),
    /// 异步解码后只修改目标通道，避免回放过期的整个材质快照。
    Map(usize, usize, Arc<image::RgbaImage>),
    /// 一次指针手势只占一个撤销位置。
    Drag(usize, u64, Box<Recipe>),
    Replace(usize, Box<Recipe>),
    Undo,
    Redo,
    SaveModel,
    ExportText,
    ExportBundle,
    SaveMaterial(usize),
    LoadMaterial(usize),
    PickMap(usize, usize),
    Set(usize, Factors),
    Enable(bool),
    Reset(usize),
    ResetAll,
    Albedo {
        index: usize,
        label: String,
        pixels: Arc<image::RgbaImage>,
    },
}
impl Edit {
    /// 保存反馈独立于材质编辑。排队、选择与最终发布均使用相同分类。
    pub fn is_export(&self) -> bool {
        matches!(
            self,
            Self::SaveModel | Self::ExportText | Self::ExportBundle | Self::SaveMaterial(_)
        )
    }
    pub fn is_file_request(&self) -> bool {
        self.is_export() || matches!(self, Self::LoadMaterial(_) | Self::PickMap(..))
    }
}
pub trait MaterialService: Send + Sync {
    fn snapshot(&self) -> Option<Arc<Snapshot>>;
    /// 排队到宿主渲染线程。成功表示已受理，不代表 GPU 已提交。
    fn submit(&self, document: u64, edit: Edit) -> anyhow::Result<()>;
}
pub struct Materials(pub Arc<dyn MaterialService>);
impl std::ops::Deref for Materials {
    type Target = dyn MaterialService;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref()
    }
}
impl cordis::Service for Materials {
    const NAME: &'static str = "rayweft/materials/v2";
}
