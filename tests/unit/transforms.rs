use super::*;
#[test]
fn cached_forest_follows_topology() -> Result<()> {
    let mut w = World::new();
    let a = w.spawn(node(None, Mat4::IDENTITY)).id();
    let b = w.spawn(node(None, Mat4::IDENTITY)).id();
    let count = |w: &mut World, id| -> Result<usize> {
        let n = w.get::<Node>(id).unwrap();
        let edit = Edit {
            id,
            parent: n.parent,
            next_parent: n.parent,
            before: n.local,
            after: n.local,
        };
        Ok(Drag::forest(w, &[edit])?.len())
    };
    assert_eq!(count(&mut w, a)?, 1);
    let child = w.spawn(node(Some(a), Mat4::IDENTITY)).id();
    assert_eq!(count(&mut w, a)?, 2);
    let rev = w.resource::<ChildrenIndex>().revision;
    Transforms.begin(&mut w, a)?;
    Transforms.translate_to(&mut w, Vec3::X)?;
    Transforms.cancel(&mut w)?;
    assert_eq!(rev, w.resource::<HierarchyRevision>().0);
    Transforms.reparent(&mut w, child, Some(b))?;
    assert_eq!(count(&mut w, a)?, 1);
    assert_eq!(count(&mut w, b)?, 2);
    Transforms.undo(&mut w)?;
    assert_eq!(count(&mut w, a)?, 2);
    Transforms.redo(&mut w)?;
    assert_eq!(count(&mut w, b)?, 2);
    w.entity_mut(child).insert(node(Some(a), Mat4::IDENTITY));
    assert_eq!(count(&mut w, a)?, 2);
    w.despawn(child);
    assert_eq!(count(&mut w, a)?, 1);
    Ok(())
}
#[test]
#[ignore = "手动 Release 大场景拖动计时"]
fn motion_cost() -> Result<()> {
    use std::time::Instant;
    for (total, moving) in [
        (1000, 100),
        (100_000, 100),
        (100_000, 10_000),
        (100_000, 100_000),
    ] {
        let mut w = World::new();
        let mut ids = Vec::with_capacity(total);
        // 16 叉树；静态和运动分支各自独立。
        for i in 0..total {
            let base = if i < moving { 0 } else { moving };
            let parent = (i > base).then(|| ids[base + (i - base - 1) / 16]);
            ids.push(w.spawn(node(parent, Mat4::IDENTITY)).id());
        }
        let mut setup = Vec::new();
        let mut frames = Vec::new();
        for round in 0..7 {
            let start = Instant::now();
            Transforms.begin_world(&mut w, &ids[..1])?;
            if round > 0 {
                setup.push(start.elapsed().as_micros());
            } else {
                println!(
                    "cold total={total} moving={moving} setup_us={}",
                    start.elapsed().as_micros()
                );
            }
            for frame in 1..=20 {
                let m = Mat4::from_translation(Vec3::X * (frame as f32 * 0.01));
                let start = Instant::now();
                let count = Transforms.preview_world(&mut w, m, |_, changed| Ok(changed.len()))?;
                if round > 0 {
                    frames.push(start.elapsed().as_micros());
                }
                assert_eq!(count, moving);
            }
            Transforms.preview_world(&mut w, Mat4::IDENTITY, |_, _| Ok(()))?;
            Transforms.finish_world(&mut w, false)?;
            assert_eq!(
                w.get::<Node>(ids[moving - 1]).unwrap().global,
                Mat4::IDENTITY
            );
        }
        setup.sort_unstable();
        frames.sort_unstable();
        println!(
            "motion total={total} moving={moving} setup_us={} frame_us={} p95_us={}",
            setup[3], frames[60], frames[113]
        );
    }
    Ok(())
}

/// 多选的成本分成取快照、连续预览、完成后回读。固定与跟随交替，避免只给后者热缓存。
#[test]
#[ignore = "手动 Release 多选中心计时"]
fn selection_center_motion_cost() -> Result<()> {
    use std::time::Instant;
    let mut w = World::new();
    let ids: Vec<_> = (0..100_000)
        .map(|i| {
            let local = Mat4::from_translation(Vec3::X * i as f32);
            w.spawn(node(None, local)).id()
        })
        .collect();
    for count in [100, 10_000] {
        let selection = &ids[..count];
        let handles: Vec<_> = selection.iter().map(|e| e.to_bits().to_string()).collect();
        let expected = [(count - 1) as f32 * 0.5, 0., 0.];
        let mut setup = [Vec::new(), Vec::new()];
        let mut frames = [Vec::new(), Vec::new()];
        let mut readback = Vec::new();
        for round in 0..14 {
            let mode = round % 2;
            let start = Instant::now();
            if mode == 0 {
                Transforms.begin_world(&mut w, selection)?;
            } else {
                assert_eq!(Transforms.begin_centered(&mut w, selection)?, expected);
            }
            if round >= 2 {
                setup[mode].push(start.elapsed().as_micros());
            }
            for i in 1..=20 {
                let delta = Mat4::from_translation(Vec3::Y * i as f32);
                let start = Instant::now();
                let n = Transforms.preview_world(&mut w, delta, |_, changed| Ok(changed.len()))?;
                if round >= 2 {
                    frames[mode].push(start.elapsed().as_micros());
                }
                assert_eq!(n, count);
            }
            Transforms.preview_world(&mut w, Mat4::IDENTITY, |_, _| Ok(()))?;
            Transforms.finish_world(&mut w, false)?;
            if mode == 1 {
                let start = Instant::now();
                let center = Transforms.selection_center_handles(&w, &handles)?;
                if round >= 2 {
                    readback.push(start.elapsed().as_micros());
                }
                assert_eq!(center, expected);
            }
        }
        readback.sort_unstable();
        for mode in 0..2 {
            setup[mode].sort_unstable();
            frames[mode].sort_unstable();
            println!(
                "roots={count} follow={} setup_us={} frame_us={} p95_us={} readback_us={}",
                mode == 1,
                setup[mode][3],
                frames[mode][60],
                frames[mode][113],
                if mode == 1 { readback[3] } else { 0 },
            );
        }
    }
    Ok(())
}

/// 同样数量的选中根，分别挂到一个装配、独立装配或文档根。只计 ECS，
/// 不把建树、渲染同步或还原手势计入连续预览。
#[test]
#[ignore = "手动 Release 多选父空间计时"]
fn parent_space_drag_cost() -> Result<()> {
    use std::time::Instant;

    const ROOTS: usize = 4096;
    for parents in [1, ROOTS, 0] {
        let mut w = World::new();
        let bases: Vec<_> = (0..parents)
            .map(|i| {
                let m = Mat4::from_translation(Vec3::X * (i as f32 * 0.01))
                    * Mat4::from_rotation_z(0.37)
                    * Mat4::from_scale(Vec3::new(-1., 2., 0.5));
                (w.spawn(node(None, m)).id(), m)
            })
            .collect();
        let ids: Vec<_> = (0..ROOTS)
            .map(|i| {
                let local = Mat4::from_translation(Vec3::Y * (i as f32 * 0.01));
                let mut n = node(None, local);
                if let Some(&(parent, basis)) = bases.get(i % parents.max(1)) {
                    n.parent = Some(parent);
                    n.global = basis * local;
                }
                w.spawn(n).id()
            })
            .collect();
        let mut setup = Vec::new();
        let mut frames = Vec::new();
        for round in 0..10 {
            let start = Instant::now();
            Transforms.begin_world(&mut w, &ids)?;
            if round > 0 {
                setup.push(start.elapsed().as_micros());
            }
            for step in 1..=32 {
                let delta = Mat4::from_rotation_y(step as f32 * 0.01)
                    * Mat4::from_translation(Vec3::X * (step as f32 * 0.1));
                let start = Instant::now();
                let n = Transforms.preview_world(&mut w, delta, |_, ids| Ok(ids.len()))?;
                if round > 0 {
                    frames.push(start.elapsed().as_micros());
                }
                assert_eq!(n, ROOTS);
            }
            Transforms.preview_world(&mut w, Mat4::IDENTITY, |_, _| Ok(()))?;
            Transforms.finish_world(&mut w, false)?;
        }
        setup.sort_unstable();
        frames.sort_unstable();
        println!(
            "parents={parents} roots={ROOTS} setup_us={} frame_us={} p95_us={}",
            setup[setup.len() / 2],
            frames[frames.len() / 2],
            frames[(frames.len() * 95).div_ceil(100) - 1],
        );
    }
    Ok(())
}

#[test]
fn world_drag_shares_only_identical_parents_and_keeps_the_last_good_pose() -> Result<()> {
    let mut w = World::new();
    // 同值不同实体不能合并；镜像、非均匀缩放和剪切必须保留。
    let mut basis = Mat4::from_scale(Vec3::new(-2., 4., 0.5));
    basis.y_axis.x = 0.25;
    basis.w_axis = Vec3::new(8., 3., 1.).extend(1.);
    let p = w.spawn(node(None, basis)).id();
    let q = w.spawn(node(None, basis)).id();
    let mut spawn = |parent, x| {
        let mut n = node(Some(parent), Mat4::from_translation(Vec3::X * x));
        n.global = basis * n.local;
        w.spawn(n).id()
    };
    let ids = [spawn(p, -1.), spawn(p, 0.), spawn(q, 1.)];
    let initial = ids.map(|e| w.get::<Node>(e).unwrap().global);
    Transforms.begin_world(&mut w, &ids)?;
    let drag = w.resource::<History>().world_drag.as_ref().unwrap();
    assert_eq!(drag.parents.len(), 2);
    let delta = Mat4::from_translation(Vec3::Y) * Mat4::from_rotation_z(0.37);
    Transforms.preview_world(&mut w, delta, |_, changed| {
        assert_eq!(changed.len(), 3);
        Ok(())
    })?;
    let saved = ids.map(|e| w.get::<Node>(e).unwrap().global);
    for (actual, before) in saved.into_iter().zip(initial) {
        assert!(actual.abs_diff_eq(delta * before, 1e-5));
    }

    // 第二帧的同步失败须回到第一帧；另一父级被修改时不能发布任何根。
    let mut calls = 0;
    let next = Mat4::from_translation(Vec3::Z);
    let failed = Transforms.preview_world(&mut w, next, |_, changed| {
        calls += 1;
        assert_eq!(changed.len(), 3);
        ensure!(calls != 1, "模拟渲染同步失败");
        Ok(())
    });
    assert!(failed.is_err());
    assert_eq!(calls, 2);
    assert_eq!(ids.map(|e| w.get::<Node>(e).unwrap().global), saved);
    w.get_mut::<Node>(q).unwrap().global = Mat4::IDENTITY;
    let conflict = Transforms.preview_world::<()>(&mut w, next, |_, _| panic!("冲突后仍然发布"));
    assert!(conflict.is_err());
    assert_eq!(ids.map(|e| w.get::<Node>(e).unwrap().global), saved);
    w.get_mut::<Node>(q).unwrap().global = basis;
    Transforms.finish_world(&mut w, true)?;
    Transforms.undo(&mut w)?;
    assert_eq!(ids.map(|e| w.get::<Node>(e).unwrap().global), initial);
    Transforms.redo(&mut w)?;
    assert_eq!(ids.map(|e| w.get::<Node>(e).unwrap().global), saved);
    Ok(())
}

#[test]
fn drag_many_frames() -> Result<()> {
    let mut w = World::new();
    let id = w.spawn(node(None, Mat4::IDENTITY)).id();
    let sample = |w: &mut World, x: f32| {
        Transforms.preview_world(w, Mat4::from_translation(Vec3::X * x), |_, ids| {
            Ok(ids.len())
        })
    };
    Transforms.begin_world(&mut w, &[id])?;
    assert!(Transforms.begin(&mut w, id).is_err());
    for i in 1..=20 {
        assert_eq!(sample(&mut w, i as f32)?, 1);
    }
    assert_eq!(sample(&mut w, 20.)?, 0);
    Transforms.finish_world(&mut w, true)?;
    assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.x, 20.);
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().global, Mat4::IDENTITY);
    Transforms.begin_world(&mut w, &[id])?;
    sample(&mut w, 2.)?;
    sample(&mut w, 0.)?;
    Transforms.finish_world(&mut w, false)?;
    Transforms.redo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.x, 20.);
    Ok(())
}
#[test]
fn center_uses_world_roots_and_preserves_history() -> Result<()> {
    let mut w = World::new();
    let at = |x, y, z| Mat4::from_translation(Vec3::new(x, y, z));
    let parent = w.spawn(node(None, at(10., 0., 0.))).id();
    let mut group = node(Some(parent), at(-2., 1., 1.));
    group.global = at(8., 1., 1.);
    let a = w.spawn(group).id();
    let mut child = node(Some(a), at(100., 30., 20.));
    child.global = at(108., 31., 21.);
    let b = w.spawn(child).id();
    let c = w.spawn(node(None, at(-2., 7., -1.))).id();
    let d = w.spawn(node(None, at(0., 2., -1.))).id();
    // 不取平均数；已被选中的父级覆盖的远处子项不应改变范围。
    let ids = [b, a, d, a, c];
    let handles = ids.map(|id| id.to_bits().to_string());
    let pivot = Transforms.selection_center_handles(&w, &handles)?;
    assert_eq!(pivot, [3., 4., 0.]);
    assert_eq!(Transforms.selection_center(&w, &[a, c, d])?, pivot);
    assert_eq!(Transforms.selection_center(&w, &[b])?, [108., 31., 21.]);
    assert!(!w.contains_resource::<History>() && !w.contains_resource::<ChildrenIndex>());

    let delta = WorldEdit {
        pivot: Some(pivot),
        rotate_deg: Some([0., 0., 90.]),
        ..Default::default()
    }
    .matrix()?;
    Transforms.world_batch(&mut w, &ids, delta, |_, changed| {
        assert_eq!(changed.len(), 4);
        Ok(())
    })?;
    let child = w.get::<Node>(b).unwrap();
    assert_eq!(child.local, at(100., 30., 20.));
    assert!(child.global.abs_diff_eq(delta * at(108., 31., 21.), 2e-5));
    assert_eq!(Transforms.undo(&mut w)?.len(), 4);
    assert_eq!(Transforms.selection_center_handles(&w, handles)?, pivot);
    assert_eq!(Transforms.redo(&mut w)?.len(), 4);
    Ok(())
}

/// 对照独立根、共用一串未选祖先的兄弟，以及祖孙全部入选的单链。
/// 分开计时：属性窗从句柄回读、手势从已解析实体取得快照，两项不包含绘制。
#[test]
#[ignore = "手动 Release 深层装配多选计时"]
fn nested_selection_cost() -> Result<()> {
    use std::time::Instant;
    const COUNT: usize = 4096;
    for (depth, chain) in [(0, false), (512, false), (0, true)] {
        let mut w = World::new();
        let mut parent = None;
        for _ in 0..depth {
            parent = Some(w.spawn(node(parent, Mat4::IDENTITY)).id());
        }
        let mut ids = Vec::with_capacity(COUNT);
        for i in 0..COUNT {
            let global = Mat4::from_translation(Vec3::X * i as f32);
            let mut n = node(parent, global);
            if chain && i > 0 {
                n.local = Mat4::from_translation(Vec3::X);
            }
            let id = w.spawn(n).id();
            ids.push(id);
            if chain {
                parent = Some(id);
            }
        }
        ids.reverse();
        let handles: Vec<_> = ids.iter().map(|id| id.to_bits().to_string()).collect();
        let x = if chain { 0. } else { (COUNT - 1) as f32 * 0.5 };
        let mut query = Vec::new();
        let mut begin = Vec::new();
        for sample in 0..8 {
            let start = Instant::now();
            let center = Transforms.selection_center_handles(&w, &handles)?;
            let query_us = start.elapsed().as_micros();
            assert_eq!(center, [x, 0., 0.]);
            let start = Instant::now();
            let pivot = Transforms.begin_centered(&mut w, &ids)?;
            let begin_us = start.elapsed().as_micros();
            assert_eq!(pivot, center);
            Transforms.finish_world(&mut w, false)?;
            if sample > 0 {
                query.push(query_us);
                begin.push(begin_us);
            }
        }
        query.sort_unstable();
        begin.sort_unstable();
        println!(
            "nested n={COUNT} ancestors={depth} chain={chain} query_us={} begin_us={}",
            query[3], begin[3]
        );
    }
    Ok(())
}

#[test]
fn selection_roots_share_paths_without_leaking_across_edits() -> Result<()> {
    let mut w = World::new();
    let mut add = |parent| w.spawn(node(parent, Mat4::IDENTITY)).id();
    let top = add(None);
    let trunk = add(Some(top));
    let left = add(Some(trunk));
    let right = add(Some(trunk));
    let leaf = add(Some(left));
    let other = add(None);
    // 同一棵树全部非空子集，两种方向和重复句柄。按独立的祖先表取期望根。
    let entities = [top, trunk, left, right, leaf, other];
    let lineage = [0, 1, 3, 3, 7, 0];
    let check = |w: &World, ids: &[Entity], expected: &[Entity]| -> Result<()> {
        let mut actual = Vec::new();
        for_each_root(w, ids, |id, _| {
            actual.push(id);
            Ok(())
        })?;
        assert_eq!(actual.len(), expected.len());
        assert!(expected.iter().all(|id| actual.contains(id)));
        Ok(())
    };
    for mask in 1..64 {
        let mut ids = Vec::new();
        let mut expected = Vec::new();
        for (i, id) in entities.iter().copied().enumerate() {
            if mask & (1 << i) != 0 {
                ids.push(id);
                if mask & lineage[i] == 0 {
                    expected.push(id);
                }
            }
        }
        check(&w, &ids, &expected)?;
        ids.reverse();
        ids.extend_from_within(..);
        check(&w, &ids, &expected)?;
    }
    let mixed = [left, leaf, right, leaf];
    Transforms.reparent(&mut w, leaf, Some(trunk))?;
    check(&w, &mixed, &[left, right, leaf])?;
    Transforms.undo(&mut w)?;
    check(&w, &mixed, &[left, right])?;
    let sync = |_: &World, changed: &[Entity]| {
        assert_eq!(changed.len(), 3);
        assert!([left, right, leaf].iter().all(|id| changed.contains(id)));
        Ok(())
    };
    Transforms.world_batch(&mut w, &mixed, Mat4::from_translation(Vec3::Y), sync)?;
    assert_eq!(
        w.get::<Node>(leaf).unwrap().global.w_axis.truncate(),
        Vec3::Y
    );
    assert_eq!(w.get::<Node>(leaf).unwrap().local, Mat4::IDENTITY);
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(leaf).unwrap().global, Mat4::IDENTITY);
    Ok(())
}

#[test]
fn covered_cycles_and_missing_ancestors_abort_before_publish() -> Result<()> {
    let mut w = World::new();
    let ok = w.spawn(node(None, Mat4::IDENTITY)).id();
    let a = w.spawn(node(None, Mat4::IDENTITY)).id();
    let b = w.spawn(node(Some(a), Mat4::IDENTITY)).id();
    let leaf = w.spawn(node(Some(b), Mat4::IDENTITY)).id();
    let reject = |w: &mut World, ids: &[Entity]| {
        assert!(Transforms.selection_center(w, ids).is_err());
        assert!(Transforms.begin_centered(w, ids).is_err());
        assert!(Transforms.editing_idle(w));
        assert!(
            Transforms
                .world_batch(w, ids, Mat4::IDENTITY, |_, _| -> Result<()> {
                    panic!("异常层级不能发布到渲染器")
                })
                .is_err()
        );
    };
    w.get_mut::<Node>(a).unwrap().parent = Some(b);
    reject(&mut w, &[ok, a, b, leaf]);
    reject(&mut w, &[leaf, b, a, ok]);
    reject(&mut w, &[leaf, leaf]);
    w.get_mut::<Node>(a).unwrap().parent = Some(a);
    reject(&mut w, &[a]);
    w.despawn(a);
    reject(&mut w, &[ok, leaf, b]);
    assert_eq!(Transforms.selection_center(&w, &[ok])?, [0.; 3]);
    Ok(())
}

#[test]
fn center_handles_extremes_and_rejects_invalid_selection() -> Result<()> {
    let mut w = World::new();
    let a = w
        .spawn(node(None, Mat4::from_translation(Vec3::splat(f32::MAX))))
        .id();
    let b = w
        .spawn(node(
            None,
            Mat4::from_translation(Vec3::new(f32::MAX, -f32::MAX, 0.)),
        ))
        .id();
    assert_eq!(
        Transforms.selection_center(&w, &[a, b])?,
        [f32::MAX, 0., f32::MAX / 2.]
    );
    assert!(Transforms.selection_center(&w, &[]).is_err());
    assert!(Transforms.selection_center_handles(&w, ["bad"]).is_err());
    w.get_mut::<Node>(b).unwrap().global.w_axis.x = f32::NAN;
    assert!(Transforms.selection_center(&w, &[a, b]).is_err());
    w.get_mut::<Node>(a).unwrap().parent = Some(b);
    w.get_mut::<Node>(b).unwrap().parent = Some(a);
    assert!(Transforms.selection_center(&w, &[a]).is_err());
    w.despawn(b);
    assert!(Transforms.selection_center(&w, &[a]).is_err());
    assert!(
        Transforms
            .selection_center_handles(&w, [b.to_bits().to_string()])
            .is_err()
    );
    Ok(())
}

#[test]
fn centered_world_edit_samples_again_after_translation() -> Result<()> {
    let mut w = World::new();
    let [a, b] = [1., 5.].map(|x| {
        w.spawn(node(None, Mat4::from_translation(Vec3::X * x)))
            .id()
    });
    let child = w
        .spawn(node(Some(a), Mat4::from_translation(Vec3::Y * 9.)))
        .id();
    w.get_mut::<Node>(child).unwrap().global = Mat4::from_translation(Vec3::new(1., 9., 0.));
    let ids = [child, b, a, b];
    let center = PivotMode::SelectionCenter;
    let sync = |_: &World, changed: &[Entity]| Ok(changed.len());
    let shift = WorldEdit {
        translation: Some([2., 3., 0.]),
        ..Default::default()
    };
    let turn = WorldEdit {
        rotate_deg: Some([0., 0., 90.]),
        ..Default::default()
    };
    assert_eq!(Transforms.world_edit(&mut w, &ids, shift, center, sync)?, 3);
    let pivot = Transforms.selection_center(&w, &ids)?;
    assert_eq!(pivot, [5., 3., 0.]);
    assert_eq!(Transforms.world_edit(&mut w, &ids, turn, center, sync)?, 3);
    let pos = |w: &World, id| w.get::<Node>(id).unwrap().global.w_axis.truncate();
    assert!(pos(&w, a).abs_diff_eq(Vec3::new(5., 1., 0.), 1e-5));
    assert!(pos(&w, child).abs_diff_eq(Vec3::new(-4., 1., 0.), 1e-5));
    assert!(pos(&w, b).abs_diff_eq(Vec3::new(5., 5., 0.), 1e-5));
    Transforms.undo(&mut w)?;
    let conflict = WorldEdit {
        pivot: Some([0.; 3]),
        ..turn
    };
    assert!(
        Transforms
            .world_edit(&mut w, &ids, conflict, center, sync)
            .is_err()
    );
    let invalid = WorldEdit {
        scale_by: Some([0.; 3]),
        ..turn
    };
    assert!(
        Transforms
            .world_edit(&mut w, &ids, invalid, center, sync)
            .is_err()
    );
    assert_eq!(pos(&w, a), Vec3::new(3., 3., 0.));
    Transforms.redo(&mut w)?;
    assert!(pos(&w, b).abs_diff_eq(Vec3::new(5., 5., 0.), 1e-5));
    Ok(())
}

#[test]
fn world_pivot_two_roots() -> Result<()> {
    let mut w = World::new();
    let roots = [1., 3.].map(|x| {
        w.spawn(node(None, Mat4::from_translation(Vec3::X * x)))
            .id()
    });
    let delta = WorldEdit {
        pivot: Some([2., 0., 0.]),
        translation: Some([0., 1., 0.]),
        rotate_deg: Some([0., 0., 90.]),
        scale_by: Some([2., 1., 1.]),
    }
    .matrix()?;
    Transforms.world_batch(&mut w, &roots, delta, |_, changed| {
        assert_eq!(changed.len(), 2);
        Ok(())
    })?;
    for (id, y) in roots.into_iter().zip([-1., 3.]) {
        assert!(
            w.get::<Node>(id)
                .unwrap()
                .global
                .w_axis
                .truncate()
                .abs_diff_eq(Vec3::new(2., y, 0.), 1e-5)
        );
    }
    assert_eq!(Transforms.undo(&mut w)?.len(), 2);
    Ok(())
}
#[test]
fn world_batch_atomic() -> Result<()> {
    let mut w = World::new();
    let a = w.spawn(node(None, Mat4::IDENTITY)).id();
    let b = w.spawn(node(Some(a), Mat4::from_translation(Vec3::X))).id();
    let parent = Mat4::from_scale(Vec3::new(2., 3., 4.));
    let p = w.spawn(node(None, parent)).id();
    let mut other = node(Some(p), Mat4::IDENTITY);
    other.global = parent;
    let c = w.spawn(other).id();
    let ids = [b, a, c, b];
    let delta = Mat4::from_translation(Vec3::Y);
    let count = Transforms.world_batch(&mut w, &ids, delta, |_, changed| Ok(changed.len()))?;
    assert_eq!(count, 3);
    assert_eq!(
        w.get::<Node>(b).unwrap().global.w_axis.truncate(),
        Vec3::X + Vec3::Y
    );
    assert_eq!(w.get::<Node>(c).unwrap().global, delta * parent);
    assert_eq!(Transforms.undo(&mut w)?.len(), 3);
    assert_eq!(w.get::<Node>(c).unwrap().global, parent);
    let mut calls = 0;
    assert!(
        Transforms
            .world_batch(&mut w, &ids, delta, |_, _| {
                calls += 1;
                ensure!(calls > 1, "模拟同步失败");
                Ok(())
            })
            .is_err()
    );
    assert_eq!(w.get::<Node>(a).unwrap().global, Mat4::IDENTITY);
    assert_eq!(Transforms.redo(&mut w)?.len(), 3);
    w.get_mut::<Node>(c).unwrap().local = Mat4::IDENTITY;
    assert!(Transforms.undo(&mut w).is_err());
    assert_eq!(w.get::<Node>(a).unwrap().global, delta);
    Ok(())
}
#[test]
fn reparent_world_and_history() -> Result<()> {
    let mut w = World::new();
    let mut m = Mat4::from_scale(Vec3::new(-2., 3., 4.));
    m.y_axis.x = 0.5;
    m.w_axis = Vec3::Y.extend(1.);
    let a = w.spawn(node(None, m)).id();
    let pose = Mat4::from_translation(Vec3::X);
    let b = w.spawn(node(None, pose)).id();
    let bad = w.spawn(node(None, Mat4::from_scale(Vec3::ZERO))).id();
    assert!(Transforms.reparent(&mut w, b, Some(bad)).is_err());
    Transforms.reparent(&mut w, b, Some(a))?;
    let child = w.get::<Node>(b).unwrap();
    assert_eq!(child.global, pose);
    assert!((m * child.local).abs_diff_eq(pose, 1e-5));
    assert!(Transforms.reparent(&mut w, a, Some(b)).is_err());
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(b).unwrap().local, pose);
    Transforms.redo(&mut w)?;
    assert_eq!(w.get::<Node>(b).unwrap().parent, Some(a));
    Transforms.reparent(&mut w, b, None)?;
    assert_eq!(w.get::<Node>(b).unwrap().local, pose);
    Ok(())
}
#[test]
fn rotate_scale_affine_origin() -> Result<()> {
    let mut m = Mat4::from_scale(Vec3::new(-2., 3., 1.));
    m.y_axis.x = 1.;
    m.w_axis = Vec3::Z.extend(1.);
    let mut edit = PoseEdit {
        position: None,
        rotate_deg: Some([0., 0., 90.]),
        scale_by: Some([2., 3., 1.]),
    };
    let next = edit.matrix(m)?;
    assert!(next.x_axis.truncate().abs_diff_eq(-Vec3::Y * 4., 1e-5));
    assert!(
        next.y_axis
            .truncate()
            .abs_diff_eq(Vec3::new(-9., 3., 0.), 1e-5)
    );
    assert_eq!(next.w_axis, m.w_axis);
    edit.scale_by = Some([1., 0., 1.]);
    assert!(edit.matrix(m).is_err());
    Ok(())
}
fn node(parent: Option<Entity>, local: Mat4) -> Node {
    Node {
        parent,
        local,
        global: local,
        source_index: 0,
    }
}
#[test]
fn concurrent_change_keeps_external_pose() -> Result<()> {
    let mut w = World::new();
    let id = w.spawn(node(None, Mat4::IDENTITY)).id();
    Transforms.begin(&mut w, id)?;
    let pose = Mat4::from_translation(Vec3::Y);
    w.get_mut::<Node>(id).unwrap().local = pose;
    assert!(Transforms.commit(&mut w).is_err());
    assert!(Transforms.cancel(&mut w).is_err());
    Transforms.invalidate_history(&mut w);
    assert_eq!(w.get::<Node>(id).unwrap().local, pose);
    Ok(())
}
#[test]
fn plugin_drag_replay() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = Context::new();
    let _handle = rt
        .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(TransformPlugin, ())))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let api = ctx.try_service::<Transforms>()?;
    let mut w = World::new();
    let root = w.spawn(node(None, Mat4::IDENTITY)).id();
    let child = w
        .spawn(node(Some(root), Mat4::from_translation(Vec3::Y)))
        .id();
    let sibling = w.spawn(node(None, Mat4::IDENTITY)).id();
    api.begin(&mut w, root)?;
    for i in 1..=20 {
        assert_eq!(
            api.translate_to(&mut w, Vec3::X * i as f32)?,
            vec![root, child]
        );
    }
    assert!(api.translate_to(&mut w, Vec3::X * 20.)?.is_empty());
    api.commit(&mut w)?;
    api.undo(&mut w)?;
    assert_eq!(w.get::<Node>(child).unwrap().global.w_axis.y, 1.);
    assert!(api.undo(&mut w).is_err());
    api.redo(&mut w)?;
    assert_eq!(w.get::<Node>(child).unwrap().global.w_axis.x, 20.);
    assert_eq!(w.get::<Node>(sibling).unwrap().global, Mat4::IDENTITY);
    Ok(())
}
#[test]
fn cancel_preserves_basis_and_rejects_nan() -> Result<()> {
    let mut w = World::new();
    let basis = Mat4::from_scale(Vec3::new(-1., 2., 3.));
    let id = w.spawn(node(None, basis)).id();
    Transforms.begin(&mut w, id)?;
    Transforms.translate_to(&mut w, Vec3::Z)?;
    assert!(Transforms.translate_to(&mut w, Vec3::NAN).is_err());
    assert_eq!(
        w.get::<Node>(id).unwrap().local,
        Mat4::from_translation(Vec3::Z) * basis
    );
    Transforms.cancel(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, basis);
    Ok(())
}
