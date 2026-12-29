//! 模型另存只持有选中分支的创作数据。节点和共用网格的身份是两回事。
use super::{
    Contents, Document, Entity, Export, Geometry, Label, Meshes, Node, Object, OriginReport,
    Primitive, SelectionOrigin, World, ensure_model_ready,
};
use crate::{
    hierarchy::{Forest, Trees},
    transforms::for_each_root,
};
use anyhow::{Context, Result, ensure};
use glam::{Mat3, Vec3};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// 由叶向根剔除不含网格的分支，避免夹带兄弟对象、空设施和机位。
/// 每个保留节点只走一次；重叠的父子勾选已经和多选变换共用去重。
fn branches(
    world: &mut World,
    mut roots: Vec<Entity>,
    selected: &[Entity],
) -> Result<Vec<(Entity, Option<usize>)>> {
    Trees.get(world);
    let tree = world.resource::<Forest>();
    ensure!(tree.sort_roots(world, &mut roots), "选中分支已变化");
    let mut pending = roots
        .into_iter()
        .rev()
        .map(|id| (id, None))
        .collect::<Vec<_>>();
    let mut order = Vec::new();
    let mut keep = Vec::new();
    while let Some((id, parent)) = pending.pop() {
        let branch = tree.nodes.get(&id).context("选中节点已移除")?;
        let slot = order.len();
        order.push((id, parent));
        keep.push(branch.mesh);
        pending.extend(
            branch
                .children
                .iter()
                .rev()
                .map(|&child| (child, Some(slot))),
        );
    }
    for i in (0..order.len()).rev() {
        if !keep[i] {
            continue;
        }
        if let Some(parent) = order[i].1 {
            keep[parent] = true;
        }
    }
    // 父子一起勾选时，空子项也可能已被去重。只剪掉隐含的空分支，
    // 明确点名的目标若无网格，不能把其余部分报成全部成功。
    if keep.contains(&false) {
        let explicit: HashSet<_> = selected.iter().copied().collect();
        for ((id, _), &used) in order.iter().zip(&keep) {
            ensure!(
                used || !explicit.contains(id),
                "「{}」没有网格，请只选择模型或包含模型的组合",
                tree.nodes[id].name
            );
        }
    }
    let mut compact = Vec::new();
    let mut indices = vec![0; order.len()];
    for (i, (id, parent)) in order.into_iter().enumerate() {
        if keep[i] {
            indices[i] = compact.len();
            compact.push((id, parent.map(|p| indices[p])));
        }
    }
    Ok(compact)
}

/// 选区实际导出几何的世界紧包围盒。逐顶点按当前世界矩阵求值，旋转后仍以真实顶点为准；
/// 同一网格共用同一线性部分时只算一次，重复平移的实例不重算。
fn selection_bounds(world: &World, order: &[(Entity, Option<usize>)]) -> Result<(Vec3, Vec3)> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut cache = HashMap::<(*const Primitive, [u32; 9]), (Vec3, Vec3)>::new();
    for &(id, _) in order {
        let Some(geometry) = world.get::<Geometry>(id) else {
            continue;
        };
        let node = world.get::<Node>(id).context("选中节点已移除")?;
        let linear = Mat3::from_mat4(node.global);
        let key = (
            Arc::as_ptr(&geometry.0) as *const Primitive,
            linear.to_cols_array().map(f32::to_bits),
        );
        let (lo, hi) = *cache.entry(key).or_insert_with(|| {
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = Vec3::splat(f32::NEG_INFINITY);
            for position in geometry.0.iter().flat_map(|p| &p.positions) {
                let v = linear * Vec3::from(*position);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            (lo, hi)
        });
        let offset = node.global.w_axis.truncate();
        min = min.min(lo + offset);
        max = max.max(hi + offset);
    }
    ensure!(min.is_finite() && max.is_finite(), "选区没有可用的几何");
    Ok((min, max))
}

/// 把模式解析成世界坐标里的锚点；平移量取它的相反数。
fn anchor(
    world: &World,
    order: &[(Entity, Option<usize>)],
    origin: SelectionOrigin,
) -> Result<[f32; 3]> {
    match origin {
        SelectionOrigin::World => Ok([0.; 3]),
        SelectionOrigin::Custom { point } => {
            ensure!(
                point.iter().all(|v| v.is_finite()),
                "自定义摆放挂点必须是有限的世界坐标"
            );
            Ok(point)
        }
        SelectionOrigin::BottomCenter | SelectionOrigin::TopCenter => {
            let (min, max) = selection_bounds(world, order)?;
            let center = ((min.as_dvec3() + max.as_dvec3()) * 0.5).as_vec3();
            let y = if origin == SelectionOrigin::BottomCenter {
                min.y
            } else {
                max.y
            };
            Ok([center.x, y, center.z])
        }
    }
}

impl Document {
    /// 冻结完整网格，不把当前镜头、裁剪名单或动画预览带进独立资产。
    pub fn export_selection(&mut self, ids: &[Entity]) -> Result<Export> {
        self.export_selection_at(ids, SelectionOrigin::World)
    }

    /// 选区另存并可选摆放原点。只平移导出副本：选区根节点在世界坐标上整体偏移，
    /// 子节点局部矩阵、共享网格、材质贴图和源文档都不改。
    pub fn export_selection_at(
        &mut self,
        ids: &[Entity],
        origin: SelectionOrigin,
    ) -> Result<Export> {
        let world = &mut self.world;
        ensure_model_ready(world)?;
        let mut roots = Vec::new();
        for_each_root(world, ids, |id, _| {
            roots.push(id);
            Ok(())
        })?;
        let root_set: HashSet<_> = roots.iter().copied().collect();
        let order = branches(world, roots, ids)?;
        let point = anchor(world, &order, origin)?;
        let offset = point.map(|v| -v);
        // 节点表下标与导出节点一一对应；显示规则只引用本次导出的节点。
        let index: HashMap<Entity, usize> = order
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();
        let mut meshes = Meshes::default();
        let mut nodes = Vec::with_capacity(order.len());
        for (id, parent) in order {
            let node = world.get::<Node>(id).context("选中节点已移除")?;
            // 选区外的祖先不写入；只在断开处使用世界矩阵，保留剪切和镜像。
            let pose = if parent.is_none() {
                if offset == [0.; 3] {
                    node.global
                } else {
                    // 只改根的平移分量，线性部分、层级与共享网格保持原样。
                    let mut pose = node.global;
                    pose.w_axis = (pose.w_axis.truncate() + Vec3::from(offset)).extend(1.);
                    pose
                }
            } else {
                node.local
            };
            nodes.push(Object {
                name: world
                    .get::<Label>(id)
                    .map(|v| v.0.to_string())
                    .unwrap_or_default(),
                parent,
                matrix: pose.to_cols_array(),
                mesh: world.get::<Geometry>(id).map(|g| meshes.intern(g)),
            });
        }
        let used = meshes
            .items
            .iter()
            .flat_map(|g| g.0.iter())
            .map(|p| p.material.unwrap_or(usize::MAX))
            .collect::<HashSet<_>>();
        let contents = Contents::from_world(world, None, Some(&used))?;
        ensure!(contents.items.len() == used.len(), "选中模型缺少绑定的材质");
        let mut out = Export::new(contents);
        out.nodes = nodes;
        out.meshes = meshes.items;
        // 选区另存只带当前显示状态的规则；脱离父链的根节点固化必要的继承值。
        out.display = Some(super::standards::display::selection(
            world, &index, &root_set,
        )?);
        out.origin = Some(OriginReport {
            mode: origin.mode(),
            point,
            offset,
        });
        Ok(out)
    }

    /// 只读当前几何求摆放锚点的世界坐标；不构建材质或导出快照。
    /// 拖动和动画预览期间也按当前姿态计算，供 GUI 实时显示。
    pub fn selection_anchor(
        &mut self,
        ids: &[Entity],
        origin: SelectionOrigin,
    ) -> Result<[f32; 3]> {
        let world = &mut self.world;
        let mut roots = Vec::new();
        for_each_root(world, ids, |id, _| {
            roots.push(id);
            Ok(())
        })?;
        let order = branches(world, roots, ids)?;
        anchor(world, &order, origin)
    }
}
