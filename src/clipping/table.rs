//! 实例所属的绘制批次和硬件对象表可以不同。这里唯一关心的是哪个实体落在哪个槽。
//! 一条引用表示该实例必须在相应框内；同槽的所有条件取交集。
use super::Visibility;
use anyhow::{Result, ensure};
use bevy_ecs::entity::Entity;

pub(crate) type Rows = [[f32; 4]; 6];

/// 顶点阶段整体剔除的槽位标记。正常区间是引用表的闭开区间 [start, end)。
pub(crate) const HIDDEN: [u32; 2] = [u32::MAX, u32::MAX];

#[derive(Default)]
pub(crate) struct Table {
    pub(crate) spans: Vec<[u32; 2]>,
    pub(crate) refs: Vec<u32>,
    pub(crate) rows: Vec<Rows>,
}

impl Visibility {
    /// 筛选不变时只动六行几何，保留按实例分配的区间和引用。
    pub(crate) fn same_filters(&self, other: &Self) -> bool {
        self.boxes().len() == other.boxes().len()
            && self
                .boxes()
                .iter()
                .zip(other.boxes())
                .all(|(a, b)| a.same_filter(b))
    }
}

impl Table {
    /// `capacity` 按使用方的槽位空间计算，未绑定的槽不引用任何过滤框。
    /// 全场框使用唯一公共区间，既不遍历实例，也不按场景规模分配。
    pub(crate) fn build(
        snapshot: &Visibility,
        capacity: usize,
        slots: impl IntoIterator<Item = (Entity, usize)>,
        limit: usize,
    ) -> Result<Self> {
        if snapshot.hidden_ids().is_empty() {
            return Self::try_build(snapshot, capacity, slots.into_iter().map(Ok), limit);
        }
        // 显隐与裁剪正交：没有框的文档也可能隐藏了实例。隐藏槽不能沿用全场共享
        // 区间，必须逐槽写入标记，由顶点阶段剔除，不改实例矩阵。
        let boxes = snapshot.boxes();
        let n = capacity;
        let limit = limit.min(u32::MAX as usize);
        ensure!(
            n <= limit / 8 && boxes.len() <= limit / size_of::<Rows>(),
            "裁剪数据超出显卡单缓冲上限"
        );
        let mut table = Self {
            spans: vec![[0, 0]; n],
            refs: Vec::new(),
            rows: boxes.iter().map(|b| b.rows()).collect(),
        };
        for (id, slot) in slots {
            ensure!(slot < n, "裁剪实例槽 {slot} 超出容量 {n}");
            if snapshot.hidden(id) {
                table.spans[slot] = HIDDEN;
                continue;
            }
            let start = table.refs.len() as u32;
            for (i, b) in boxes.iter().enumerate() {
                if b.applies(id) {
                    ensure!(
                        table.refs.len() < limit / 4,
                        "实例裁剪引用超出显卡单缓冲上限"
                    );
                    table.refs.push(i as u32);
                }
            }
            table.spans[slot] = [start, table.refs.len() as u32];
        }
        if table.hides() && table.rows.is_empty() {
            // 着色器仍按 array<Bounds> 绑定；补一行永不被引用的占位，保持元素步长。
            table.rows.push([[0.; 4]; 6]);
        }
        Ok(table)
    }

    /// 硬件对象槽逐个解析，遇到缺失的可见实例直接返回，不额外收集一份全场映射。
    pub(crate) fn try_build(
        snapshot: &Visibility,
        capacity: usize,
        slots: impl IntoIterator<Item = Result<(Entity, usize)>>,
        limit: usize,
    ) -> Result<Self> {
        let boxes = snapshot.boxes();
        let shared = boxes.iter().all(|b| b.unrestricted());
        let n = if shared { 1 } else { capacity };
        let limit = limit.min(u32::MAX as usize);
        ensure!(
            n <= limit / 8 && boxes.len() <= limit / size_of::<Rows>(),
            "裁剪数据超出显卡单缓冲上限"
        );
        let mut table = Self {
            spans: vec![[0, 0]; n],
            refs: Vec::new(),
            rows: boxes.iter().map(|b| b.rows()).collect(),
        };
        if shared {
            table.refs.extend(0..boxes.len() as u32);
            table.spans[0][1] = boxes.len() as u32;
            return Ok(table);
        }
        // 两种渲染器都按各自上传的槽号取表，不能用实体查询顺序或共享网格号代替。
        for entry in slots {
            let (id, slot) = entry?;
            ensure!(slot < n, "裁剪实例槽 {slot} 超出容量 {n}");
            let start = table.refs.len() as u32;
            for (i, b) in boxes.iter().enumerate() {
                if b.applies(id) {
                    ensure!(
                        table.refs.len() < limit / 4,
                        "实例裁剪引用超出显卡单缓冲上限"
                    );
                    table.refs.push(i as u32);
                }
            }
            table.spans[slot] = [start, table.refs.len() as u32];
        }
        Ok(table)
    }

    pub(crate) fn at(&self, slot: usize) -> impl Iterator<Item = &Rows> {
        let slot = if self.spans.len() == 1 { 0 } else { slot };
        let [a, b] = self.spans.get(slot).copied().unwrap_or_default();
        let (a, b) = if [a, b] == HIDDEN { (0, 0) } else { (a, b) };
        self.refs[a as usize..b as usize]
            .iter()
            .map(|&i| &self.rows[i as usize])
    }

    /// 是否存在顶点阶段剔除的槽位。引用表为空时仍需保留绑定组，不能退回无限制。
    pub(crate) fn hides(&self) -> bool {
        self.spans.contains(&HIDDEN)
    }

    pub(crate) fn data(&self) -> [&[u8]; 3] {
        [
            bytemuck::cast_slice(&self.spans),
            bytemuck::cast_slice(&self.refs),
            bytemuck::cast_slice(&self.rows),
        ]
    }
}
