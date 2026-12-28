use super::*;
use crate::{
    clipping::{ClipVolume, Filter},
    native::Label,
    scene::Primitive,
    transforms::{Transforms, clips::Clip},
};
use glam::Mat4;
use std::collections::BTreeSet;
use std::sync::Arc;

fn node(parent: Option<Entity>) -> Node {
    Node {
        source_index: 0,
        parent,
        local: Mat4::IDENTITY,
        global: Mat4::IDENTITY,
    }
}

fn geometry() -> Geometry {
    Geometry(Arc::<[Primitive]>::from(Vec::new()))
}

/// 几何实例：同一份共享几何可以放置多次，名称也可以重复。
fn mesh(w: &mut World, parent: Option<Entity>, name: &str, geometry: &Geometry) -> Entity {
    w.spawn((node(parent), Label(name.into()), geometry.clone()))
        .id()
}

fn group(w: &mut World, parent: Option<Entity>, name: &str) -> anyhow::Result<Entity> {
    Transforms.group(w, parent, name)
}

fn members(w: &World) -> BTreeSet<Entity> {
    Trees.members(w).collect()
}

fn scope(w: &World) -> Vec<Entity> {
    Trees.scope(w).to_vec()
}

#[test]
fn menu_matches_selected_ancestors_only_for_viewport_hits() -> anyhow::Result<()> {
    let mut w = World::new();
    let g = group(&mut w, None, "同名")?;
    let peer = group(&mut w, None, "同名")?;
    let geo = geometry();
    let a = mesh(&mut w, Some(g), "板", &geo);
    let b = mesh(&mut w, Some(peer), "板", &geo);
    Trees.select(&mut w, g)?;
    assert!(Trees.selection_covers(&w, g, false));
    assert!(!Trees.selection_covers(&w, a, false));
    assert!(Trees.selection_covers(&w, a, true));
    assert!(!Trees.selection_covers(&w, b, true));
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.mark(&mut w, Marks::Toggle(peer))?;
    assert!(Trees.selection_covers(&w, b, true));
    Trees.enter(&mut w, g)?;
    Trees.select(&mut w, a)?;
    assert!(!Trees.selection_covers(&w, b, true));
    Ok(())
}

#[test]
fn first_mode_change_invalidates_empty_selection_once() {
    let mut w = World::new();
    let initial = Trees.selection_revision(&w);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    let changed = Trees.selection_revision(&w);
    assert_ne!(initial, changed);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.sync_scope(&mut w);
    assert_eq!(Trees.selection_revision(&w), changed);
}

#[test]
fn mode_defaults_direct_and_serializes_snake_case() -> anyhow::Result<()> {
    let w = World::new();
    assert_eq!(SelectionMode::default(), SelectionMode::Direct);
    assert_eq!(Trees.mode(&w), SelectionMode::Direct);
    assert!(Trees.scope(&w).is_empty());
    assert_eq!(serde_json::to_string(&SelectionMode::Direct)?, "\"direct\"");
    assert_eq!(
        serde_json::to_string(&SelectionMode::Hierarchical)?,
        "\"hierarchical\""
    );
    let schema = serde_json::to_value(schemars::schema_for!(SelectionMode))?;
    let text = schema.to_string();
    assert!(text.contains("\"direct\"") && text.contains("\"hierarchical\""));
    Ok(())
}

#[test]
fn direct_mode_keeps_arbitrary_levels_and_skips_noop_revision() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, None, "乙")?;
    let child = group(&mut w, Some(a), "子")?;
    Trees.select(&mut w, a)?;
    Trees.mark(&mut w, Marks::Toggle(child))?;
    assert_eq!(members(&w), BTreeSet::from([a, child]));
    assert_eq!(Trees.selected(&w), Some(a));
    // 重选当前主项仍收束为单选并递增代次。
    Trees.select(&mut w, a)?;
    assert_eq!(members(&w), BTreeSet::from([a]));
    let stamp = Trees.selection_revision(&w);
    Trees.select(&mut w, a)?;
    Trees.mark(&mut w, Marks::Extend(vec![]))?;
    assert_eq!(Trees.selection_revision(&w), stamp);
    Trees.mark(&mut w, Marks::Extend(vec![b, child]))?;
    assert_eq!(members(&w), BTreeSet::from([a, b, child]));
    Trees.mark(&mut w, Marks::Clear)?;
    assert_eq!(Trees.selected(&w), None);
    let stamp = Trees.selection_revision(&w);
    Trees.mark(&mut w, Marks::Clear)?;
    assert_eq!(Trees.selection_revision(&w), stamp);
    assert!(Trees.scope(&w).is_empty());
    assert_eq!(Trees.scope_target(&w, child), Some(child));
    Ok(())
}

#[test]
fn scope_target_promotes_hits_to_current_scope_child() -> anyhow::Result<()> {
    let mut w = World::new();
    let root = group(&mut w, None, "楼")?;
    let floor = group(&mut w, Some(root), "层")?;
    let sibling = group(&mut w, Some(root), "另一层")?;
    let geo = geometry();
    let deep = mesh(&mut w, Some(floor), "灯", &geo);
    let outside = mesh(&mut w, None, "外", &geo);
    assert_eq!(Trees.scope_target(&w, deep), Some(deep));
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    // 根范围：根节点本身就是根范围的直接孩子；深层命中归到根层的直接孩子。
    assert_eq!(Trees.scope_target(&w, deep), Some(root));
    assert_eq!(Trees.scope_target(&w, floor), Some(root));
    assert_eq!(Trees.scope_target(&w, sibling), Some(root));
    assert_eq!(Trees.scope_target(&w, outside), Some(outside));
    assert_eq!(Trees.scope_target(&w, root), Some(root));
    assert!(!Trees.can_enter(&w, deep));
    assert!(Trees.can_enter(&w, root));
    assert!(Trees.enter(&mut w, root)?);
    assert_eq!(scope(&w), [root]);
    assert_eq!(Trees.scope_target(&w, deep), Some(floor));
    assert_eq!(Trees.scope_target(&w, outside), None);
    assert_eq!(Trees.scope_target(&w, sibling), Some(sibling));
    assert_eq!(Trees.scope_target(&w, floor), Some(floor));
    assert_eq!(Trees.scope_target(&w, root), None);
    assert!(!Trees.can_enter(&w, root));
    assert!(Trees.can_enter(&w, floor));
    assert!(Trees.enter(&mut w, floor)?);
    assert_eq!(scope(&w), [root, floor]);
    assert_eq!(Trees.scope_target(&w, deep), Some(deep));
    assert_eq!(Trees.scope_target(&w, floor), None);
    assert_eq!(Trees.scope_target(&w, root), None);
    // 叶子不进入，也不递增代次；范围外的组合不可进入。
    let stamp = Trees.selection_revision(&w);
    assert!(!Trees.enter(&mut w, deep)?);
    assert_eq!(Trees.selection_revision(&w), stamp);
    assert_eq!(scope(&w), [root, floor]);
    assert!(Trees.enter(&mut w, sibling).is_err());
    // 森林已随结构版本刷新时 can_enter 直接查缓存；结构改变后仍正确。
    Trees.get(&mut w);
    assert!(!Trees.can_enter(&w, deep));
    let fresh = group(&mut w, Some(floor), "新层")?;
    assert!(!Trees.can_enter(&w, fresh));
    let _ = mesh(&mut w, Some(fresh), "新叶", &geo);
    assert!(Trees.can_enter(&w, fresh));
    Ok(())
}

#[test]
fn select_aligns_scope_to_target_parent() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let deep = mesh(&mut w, Some(b), "叶", &geo);
    let other = mesh(&mut w, None, "根叶", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, deep)?;
    assert_eq!(scope(&w), [a, b]);
    assert_eq!(members(&w), BTreeSet::from([deep]));
    assert_eq!(Trees.selected(&w), Some(deep));
    let stamp = Trees.selection_revision(&w);
    Trees.select(&mut w, deep)?;
    assert_eq!(Trees.selection_revision(&w), stamp);
    Trees.select(&mut w, other)?;
    assert!(scope(&w).is_empty());
    assert_eq!(Trees.selected(&w), Some(other));
    // 层次模式精确选中组合自身：范围对齐到它的父层。
    Trees.select(&mut w, b)?;
    assert_eq!(scope(&w), [a]);
    assert_eq!(members(&w), BTreeSet::from([b]));
    Ok(())
}

#[test]
fn switching_to_hierarchical_keeps_primary_and_same_level_members() -> anyhow::Result<()> {
    let mut w = World::new();
    let g = group(&mut w, None, "组")?;
    let geo = geometry();
    let one = mesh(&mut w, Some(g), "一", &geo);
    let two = mesh(&mut w, Some(g), "二", &geo);
    let root = mesh(&mut w, None, "根", &geo);
    Trees.select(&mut w, one)?;
    Trees.mark(&mut w, Marks::Toggle(two))?;
    Trees.mark(&mut w, Marks::Toggle(root))?;
    assert_eq!(members(&w), BTreeSet::from([one, two, root]));
    assert_eq!(Trees.selected(&w), Some(one));
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert_eq!(Trees.selected(&w), Some(one));
    assert_eq!(members(&w), BTreeSet::from([one, two]));
    assert_eq!(scope(&w), [g]);
    let stamp = Trees.selection_revision(&w);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert_eq!(Trees.selection_revision(&w), stamp);
    Trees.set_mode(&mut w, SelectionMode::Direct);
    assert_eq!(Trees.selected(&w), Some(one));
    assert_eq!(members(&w), BTreeSet::from([one, two]));
    assert_eq!(scope(&w), [g]);
    Ok(())
}

#[test]
fn toggling_across_levels_jumps_scope_and_selects_only_that_row() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(b), "x", &geo);
    let y = mesh(&mut w, Some(b), "y", &geo);
    let root = mesh(&mut w, None, "根", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, x)?;
    assert_eq!(scope(&w), [a, b]);
    Trees.mark(&mut w, Marks::Toggle(y))?;
    assert_eq!(members(&w), BTreeSet::from([x, y]));
    assert_eq!(scope(&w), [a, b]);
    assert_eq!(Trees.selected(&w), Some(x));
    // 勾选根层：路径跳到根层并只留该行。
    Trees.mark(&mut w, Marks::Toggle(root))?;
    assert!(scope(&w).is_empty());
    assert_eq!(members(&w), BTreeSet::from([root]));
    assert_eq!(Trees.selected(&w), Some(root));
    // 再勾选深层：跳到深层。
    Trees.mark(&mut w, Marks::Toggle(x))?;
    assert_eq!(scope(&w), [a, b]);
    assert_eq!(members(&w), BTreeSet::from([x]));
    assert_eq!(Trees.selected(&w), Some(x));
    Ok(())
}

#[test]
fn shift_extend_filters_to_primary_level() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(b), "x", &geo);
    let y = mesh(&mut w, Some(b), "y", &geo);
    let z = mesh(&mut w, Some(a), "z", &geo);
    let root = mesh(&mut w, None, "根", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, x)?;
    Trees.mark(&mut w, Marks::Extend(vec![y, z, root]))?;
    assert_eq!(members(&w), BTreeSet::from([x, y]));
    assert_eq!(scope(&w), [a, b]);
    assert_eq!(Trees.selected(&w), Some(x));
    // 无主项时以当前范围层过滤，并取首个保留项为主项。
    Trees.clear_selection(&mut w);
    Trees.mark(&mut w, Marks::Extend(vec![root, y]))?;
    assert_eq!(members(&w), BTreeSet::from([y]));
    assert_eq!(Trees.selected(&w), Some(y));
    assert_eq!(scope(&w), [a, b]);
    Ok(())
}

#[test]
fn enter_clears_out_of_scope_selection_and_leave_selects_the_group() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(b), "x", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, a)?;
    assert!(scope(&w).is_empty());
    assert!(Trees.enter(&mut w, a)?);
    assert_eq!(scope(&w), [a]);
    assert_eq!(members(&w), BTreeSet::new());
    assert_eq!(Trees.selected(&w), None);
    Trees.select(&mut w, b)?;
    assert_eq!(scope(&w), [a]);
    assert!(Trees.enter(&mut w, b)?);
    assert_eq!(scope(&w), [a, b]);
    assert_eq!(members(&w), BTreeSet::new());
    Trees.select(&mut w, x)?;
    assert_eq!(members(&w), BTreeSet::from([x]));
    // 退到中间层：选回刚离开的乙。
    assert!(Trees.leave(&mut w, 1)?);
    assert_eq!(scope(&w), [a]);
    assert_eq!(members(&w), BTreeSet::from([b]));
    assert_eq!(Trees.selected(&w), Some(b));
    assert!(Trees.leave(&mut w, 0)?);
    assert!(scope(&w).is_empty());
    assert_eq!(members(&w), BTreeSet::from([a]));
    assert_eq!(Trees.selected(&w), Some(a));
    let stamp = Trees.selection_revision(&w);
    assert!(!Trees.leave(&mut w, 0)?);
    assert_eq!(Trees.selection_revision(&w), stamp);
    assert!(Trees.leave(&mut w, 1).is_err());
    assert_eq!(Trees.selection_revision(&w), stamp);
    assert!(scope(&w).is_empty());
    Ok(())
}

#[test]
fn sync_scope_follows_reparent_and_undo() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, None, "乙")?;
    let c = group(&mut w, Some(a), "丙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(c), "x", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, x)?;
    assert_eq!(scope(&w), [a, c]);
    let structure = Trees.revision(&w);
    let stamp = Trees.selection_revision(&w);
    Trees.sync_scope(&mut w);
    assert_eq!(Trees.selection_revision(&w), stamp);
    // 最内层组合丙重挂到根：范围跟随丙，选中的 x 仍在范围内。
    Transforms.reparent(&mut w, c, None)?;
    assert!(Trees.revision(&w) > structure);
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [c]);
    assert_eq!(members(&w), BTreeSet::from([x]));
    assert_eq!(Trees.selected(&w), Some(x));
    // 撤销重挂：丙回到甲下，范围随之恢复。
    Transforms.undo(&mut w)?;
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [a, c]);
    assert_eq!(members(&w), BTreeSet::from([x]));
    // 外层组合甲重挂到乙下：路径补全为乙→甲→丙。
    Transforms.reparent(&mut w, a, Some(b))?;
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [b, a, c]);
    assert_eq!(members(&w), BTreeSet::from([x]));
    Transforms.undo(&mut w)?;
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [a, c]);
    assert_eq!(members(&w), BTreeSet::from([x]));
    Ok(())
}

#[test]
fn sync_scope_repairs_removed_group_and_drops_members() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(b), "x", &geo);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, x)?;
    assert_eq!(scope(&w), [a, b]);
    Transforms.delete_branch(&mut w, b, |_, _| Ok(()))?;
    // 同步前读取也按仍存活的范围收束。
    assert_eq!(members(&w), BTreeSet::new());
    assert_eq!(Trees.selected(&w), None);
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [a]);
    assert_eq!(members(&w), BTreeSet::new());
    // 撤销删除恢复节点，但范围不再自动进入已退出的乙。
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Trees.sync_scope(&mut w);
    assert_eq!(scope(&w), [a]);
    assert_eq!(members(&w), BTreeSet::new());
    assert!(Trees.leave(&mut w, 0)?);
    assert!(scope(&w).is_empty());
    assert_eq!(Trees.selected(&w), Some(a));
    Ok(())
}

#[test]
fn duplicate_instances_and_names_do_not_confuse_the_path() -> anyhow::Result<()> {
    let mut w = World::new();
    let first = group(&mut w, None, "同名")?;
    let second = group(&mut w, None, "同名")?;
    let geo = geometry();
    let one = mesh(&mut w, Some(first), "零件", &geo);
    let two = mesh(&mut w, Some(second), "零件", &geo);
    assert_ne!(one, two);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, two)?;
    assert_eq!(scope(&w), [second]);
    assert_eq!(Trees.selected(&w), Some(two));
    assert_eq!(Trees.scope_target(&w, two), Some(two));
    assert_eq!(Trees.scope_target(&w, one), None);
    Trees.select(&mut w, one)?;
    assert_eq!(scope(&w), [first]);
    assert_eq!(Trees.scope_target(&w, one), Some(one));
    Ok(())
}

#[test]
fn clip_filter_draft_stays_out_of_export_selection() -> anyhow::Result<()> {
    let mut w = World::new();
    let g = group(&mut w, None, "组")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(g), "x", &geo);
    let y = mesh(&mut w, Some(g), "y", &geo);
    let clip = Clip {
        shape: ClipVolume::behind(5.),
        filter: Arc::new(Filter::default()),
        enabled: true,
    };
    let (frame, ()) = Transforms.create_clip(&mut w, "框", Mat4::IDENTITY, clip, |_, _| Ok(()))?;
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, frame)?;
    assert!(Trees.editing_filter(&w));
    assert_eq!(members(&w), BTreeSet::from([frame]));
    // 候选草稿可以跨层，导出选集不变。
    Trees.mark(&mut w, Marks::Toggle(x))?;
    Trees.mark(&mut w, Marks::Toggle(y))?;
    assert_eq!(
        Trees.candidates(&w).collect::<BTreeSet<_>>(),
        BTreeSet::from([x, y])
    );
    assert_eq!(members(&w), BTreeSet::from([frame]));
    assert_eq!(Trees.selected(&w), Some(frame));
    Trees.mark(&mut w, Marks::Clear)?;
    assert_eq!(Trees.candidates(&w).count(), 0);
    let stamp = Trees.selection_revision(&w);
    Trees.mark(&mut w, Marks::Clear)?;
    assert_eq!(Trees.selection_revision(&w), stamp);
    // 选中普通节点结束草稿编辑并清空草稿。
    Trees.mark(&mut w, Marks::Toggle(x))?;
    assert!(Trees.editing_filter(&w));
    Trees.select(&mut w, x)?;
    assert!(!Trees.editing_filter(&w));
    assert_eq!(Trees.candidates(&w).count(), 0);
    assert_eq!(members(&w), BTreeSet::from([x]));
    assert_eq!(scope(&w), [g]);
    // clear_selection 一并清掉草稿与主项，路径和模式保留。
    Trees.select(&mut w, frame)?;
    Trees.mark(&mut w, Marks::Toggle(y))?;
    Trees.clear_selection(&mut w);
    assert_eq!(members(&w), BTreeSet::new());
    assert_eq!(Trees.selected(&w), None);
    assert_eq!(Trees.candidates(&w).count(), 0);
    assert_eq!(Trees.mode(&w), SelectionMode::Hierarchical);
    assert!(scope(&w).is_empty());
    let stamp = Trees.selection_revision(&w);
    Trees.clear_selection(&mut w);
    assert_eq!(Trees.selection_revision(&w), stamp);
    Ok(())
}

#[test]
fn selection_and_scope_never_rebuild_the_structure() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = group(&mut w, None, "甲")?;
    let b = group(&mut w, Some(a), "乙")?;
    let geo = geometry();
    let x = mesh(&mut w, Some(b), "x", &geo);
    let y = mesh(&mut w, Some(b), "y", &geo);
    Trees.get(&mut w);
    let structure = Trees.revision(&w);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, x)?;
    Trees.mark(&mut w, Marks::Toggle(y))?;
    Trees.mark(&mut w, Marks::Extend(vec![x]))?;
    Trees.clear_selection(&mut w);
    assert!(Trees.leave(&mut w, 1)?);
    assert_eq!(scope(&w), [a]);
    assert!(Trees.enter(&mut w, b)?);
    assert_eq!(scope(&w), [a, b]);
    Trees.sync_scope(&mut w);
    Trees.set_mode(&mut w, SelectionMode::Direct);
    assert_eq!(Trees.revision(&w), structure);
    Ok(())
}
