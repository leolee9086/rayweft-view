//! 两种读取器只共享数据和格式规则，不链接光纬或图形后端。
mod archive;
pub mod material;
mod wire;
pub use archive::{Archive, text};
use serde::Serialize;
pub use wire::{Kind, run};

/// 光纬公开材质契约的序列化视图，不依赖窗口、渲染器或宿主进程。
#[derive(Clone, Debug, Serialize, PartialEq)]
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
    pub height: f32,
    /// 置换细分：每条边分成 2^height_refine 段（0..=3）。只在置换设置变化时重算。
    pub height_refine: u32,
    /// 高度源：false = 基础色（贴图或常数）的亮度；true = 专用高度图（红通道）。
    pub height_map: bool,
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

#[derive(Clone, Debug, Default, Serialize)]
pub struct Material {
    pub name: String,
    pub settings: Settings,
    pub maps: [Option<usize>; 8],
    pub height_map: Option<usize>,
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct Node {
    pub name: String,
    pub matrix: [f32; 16],
    pub mesh: Option<usize>,
    pub children: Vec<usize>,
}

#[derive(Default, Debug, Clone)]
pub struct Part {
    pub material: usize,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

#[derive(Default, Debug)]
pub struct Asset {
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
    pub meshes: Vec<Vec<Part>>,
    pub materials: Vec<Material>,
    pub images: Vec<Vec<u8>>,
    pub warnings: Vec<String>,
    /// 库内资源名与通道处理共同决定像素身份，不按文件名全局合并。
    pub cache: std::collections::HashMap<String, usize>,
}
