use super::*;
use crate::clipping::{ClipVolume, Filter, Placed, Table, Visibility};
use bevy_ecs::prelude::{Entity, World};
use glam::Mat4;
use std::collections::HashSet;
use std::sync::Arc;

fn mask(ids: &[Entity]) -> Arc<HashSet<Entity>> {
    Arc::new(ids.iter().copied().collect())
}

#[test]
fn hidden_slots_use_vertex_marker_without_boxes() -> anyhow::Result<()> {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let masked = Visibility::mounted(Vec::new(), mask(&[a]), true);
    // 没有裁剪框时 is_empty 仍为真；隐藏集必须单独生效。
    assert!(masked.is_empty());
    let table = Table::build(&masked, 2, [(a, 0), (b, 1)], 256)?;
    assert!(table.hides());
    assert_eq!(table.spans[0], [u32::MAX, u32::MAX]);
    assert_eq!(table.spans[1], [0, 0]);
    assert!(table.refs.is_empty());
    assert_eq!(table.at(0).count(), 0);
    assert_eq!(table.at(1).count(), 0);
    // 仍保留一行占位，绑定组按 array<Bounds> 有效。
    assert_eq!(table.rows.len(), 1);
    // 恢复显示：没有任何框和隐藏时回到共享区间。
    let open = Visibility::mounted(Vec::new(), mask(&[]), false);
    let table = Table::build(&open, 2, [(a, 0), (b, 1)], 256)?;
    assert!(!table.hides());
    assert_eq!(table.spans, vec![[0, 0]]);
    assert!(table.rows.is_empty());
    Ok(())
}

#[test]
fn hidden_slot_drops_clipping_while_others_keep_it() -> anyhow::Result<()> {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let clip = world.spawn_empty().id();
    let placed = || Placed::new(ClipVolume::behind(2.), Mat4::IDENTITY, Filter::default());
    let masked = Visibility::mounted(vec![(clip, placed()?)], mask(&[a]), true);
    let table = Table::build(&masked, 2, [(a, 0), (b, 1)], 256)?;
    assert_eq!(table.spans[0], [u32::MAX, u32::MAX]);
    assert_eq!(table.at(0).count(), 0);
    assert_eq!(table.at(1).count(), 1);
    let shown = Visibility::mounted(vec![(clip, placed()?)], mask(&[]), false);
    let table = Table::build(&shown, 2, [(a, 0), (b, 1)], 256)?;
    assert!(!table.hides());
    assert_eq!(table.at(0).count(), 1);
    // 所有实例共用无限定框时只分配一段；按逻辑槽读，不越界读物理区间。
    assert_eq!(table.spans.len(), 1);
    assert_eq!(
        table.at(0).collect::<Vec<_>>(),
        table.at(1).collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn preview_tracks_hidden_only_snapshots_and_reports_mask_changes() -> anyhow::Result<()> {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let empty = Visibility::new(Vec::new());
    let masked = Visibility::mounted(Vec::new(), mask(&[a]), true);
    assert!(super::visibility::tracked(None).is_none());
    assert!(super::visibility::tracked(Some(&empty)).is_none());
    assert!(super::visibility::tracked(Some(&masked)).is_some());
    assert!(!super::visibility::mask_changed(None, Some(&empty)));
    assert!(super::visibility::mask_changed(None, Some(&masked)));
    assert!(super::visibility::mask_changed(Some(&masked), None));
    assert!(!super::visibility::mask_changed(None, None));
    // 同一隐藏集重新求值（新 Arc）不是显隐变化，仍可走只移动框的增量路径。
    let again = Visibility::mounted(Vec::new(), mask(&[a]), true);
    assert!(!super::visibility::mask_changed(
        Some(&masked),
        Some(&again)
    ));
    let other = Visibility::mounted(Vec::new(), mask(&[]), false);
    assert!(super::visibility::mask_changed(Some(&masked), Some(&other)));
    // 克隆共享同一份 Arc 快照：指针相同直接判定未变，不做隐藏集深比较。
    let shared = masked.clone();
    assert!(!super::visibility::mask_changed(
        Some(&masked),
        Some(&shared)
    ));
    Ok(())
}

#[test]
fn outline_visible_excludes_hidden_entities_only() {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let ids: HashSet<Entity> = [a, b].into();
    assert_eq!(outline::visible(&world, ids.clone()), ids);
    world.insert_resource(Visibility::mounted(Vec::new(), mask(&[a]), true));
    let expected: HashSet<Entity> = [b].into();
    assert_eq!(outline::visible(&world, ids), expected);
}
