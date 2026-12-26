//! 生成器面向米制平面，而不是面向某个渲染器或视口像素。
//! 宿主缓存冻结后的结果，全部贴图按 Recipe 通道约定解释。
use crate::Recipe;

/// 外环及孔均不重复首点；phase_m 是绑定随宿主产生的米制位移。
/// 只用无限平铺的生成器可忽略轮廓，局部烘焙则可按此窗口确定图幅。
#[derive(Clone, Copy)]
pub struct Domain<'a> {
    pub rings: &'a [Vec<[f64; 2]>],
    pub phase_m: [f64; 2],
    pub max_edge_px: u32,
}

/// 两个仿射梯度把平面上的米换为归一化图像坐标；V 向下。
/// 先以双精度减参考点，再转为顶点精度，避免大世界坐标吃掉相位。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mapping {
    pub origin_m: [f64; 2],
    pub du: [f64; 2],
    pub dv: [f64; 2],
    pub translation: [f64; 2],
}

impl Mapping {
    fn coordinates(self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [u, v] = self.origin_m;
        let [du, dv] = self.translation;
        [(self.du, du), (self.dv, dv)].map(|([a, b], t)| (x - u) * a + (y - v) * b + t)
    }

    pub fn uv(self, point: [f64; 2]) -> [f32; 2] {
        self.coordinates(point).map(|v| v as f32)
    }

    /// 为重复采样的整片网格选一个就近参考点，只移除共同的整周期。
    /// 保留两个梯度，因此反向、旋转和跨越多个周期的三角形仍能连续插值。
    /// 不能逐顶点取小数部分，也不能用于有边界的烘焙图幅。
    pub fn repeated_near(self, origin_m: [f64; 2]) -> Self {
        let translation = self.coordinates(origin_m).map(|v| v.rem_euclid(1.));
        Self {
            origin_m,
            translation,
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    /// 标注、图纸等只显示颜色；与照明无关，也不向场景加灯。
    Graphic,
    /// 标准物理材质，参与当前光线域内的着色。
    Surface,
}

#[derive(Clone, Debug)]
pub struct Generated {
    pub mapping: Mapping,
    pub response: Response,
    pub recipe: Recipe,
}

/// 实现持有编译好的只读参数或外部程序快照，输入不含 ECS、设备、相机或文件路径。
/// 一个实现可按需生成所有八个通道，Arc 可由不同实例和图像后端共享。
pub trait Generator: Send + Sync {
    fn generate(&self, domain: Domain<'_>) -> anyhow::Result<Generated>;
}
