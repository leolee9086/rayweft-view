//! 外围插件只依赖此契约。快照不可变，命令携带文档代次，索引仅在本代次有效。
use std::sync::Arc;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Factors {
    pub color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
}
pub struct Entry {
    pub name: String,
    pub value: Factors,
    pub original: Factors,
    pub albedo: Option<String>,
}
pub struct Snapshot {
    pub document: u64,
    pub enabled: bool,
    pub entries: Vec<Entry>,
}
pub enum Edit {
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
    const NAME: &'static str = "rayweft/materials/v1";
}
