use super::*;
use bevy_ecs::world::World;
use glam::Mat4;
use rayweft_view::{hierarchy::Trees, scene::Node};
#[test]
fn chinese_input_and_rename_history() -> anyhow::Result<()> {
    use egui::{Event::Ime, ImeEvent};
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let id = Transforms.group(&mut w, None, "书房")?;
    let mut o = Outline {
        selected: Some(id),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let frame = |o: &mut Outline, w: &mut World, events| {
        let _ = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| o.toolbar(ui, Trees.get(w)),
        );
    };
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "书房");
    ctx.memory_mut(|m| m.request_focus(egui::Id::new(("tree-name", Some(id)))));
    o.name.clear();
    frame(
        &mut o,
        &mut w,
        vec![Ime(ImeEvent::Preedit {
            text: "diao deng".into(),
            active_range_chars: None,
        })],
    );
    assert!(o.action.is_none());
    frame(&mut o, &mut w, vec![Ime(ImeEvent::Commit("吊灯".into()))]);
    assert_eq!(o.name, "吊灯");
    Transforms.rename(&mut w, id, &o.name)?;
    frame(&mut o, &mut w, vec![]);
    for (redo, expected) in [(false, "书房"), (true, "吊灯")] {
        Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
        frame(&mut o, &mut w, vec![]);
        assert_eq!(o.name, expected);
    }
    Transforms.rename(&mut w, id, "一楼 · 灯具")?;
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "一楼 · 灯具");
    o.name = "保留草稿".into();
    Transforms.rename(&mut w, id, "卧室")?;
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "保留草稿");
    Ok(())
}

#[test]
#[ignore = "十万节点定位计时"]
fn large_selection() {
    let mut w = World::new();
    let mut ids = Vec::new();
    for i in 0..100000 {
        ids.push(
            w.spawn(Node {
                source_index: i,
                parent: if i == 0 {
                    None
                } else {
                    Some(ids[(i - 1) / 16])
                },
                local: Mat4::IDENTITY,
                global: Mat4::IDENTITY,
            })
            .id(),
        );
    }
    let start = std::time::Instant::now();
    let t = Trees.get(&mut w);
    let build = start.elapsed();
    let mut o = Outline::default();
    let start = std::time::Instant::now();
    o.rebuild(t);
    let index = start.elapsed();
    assert_eq!(o.visible.len(), ids.len());
    let start = std::time::Instant::now();
    for i in 0..10000 {
        let id = ids[(7919 * i) % ids.len()];
        o.reveal(t, id);
        assert_eq!(o.visible[o.positions[&id]].0, id);
    }
    let elapsed = start.elapsed();
    eprintln!("100k forest={build:?} visible={index:?} reveal_10k={elapsed:?}");
    o.collapsed.insert(ids[0]);
    o.rebuild(t);
    assert_eq!(o.visible.len(), 1);
    o.reveal(t, ids[99999]);
    assert!(o.dirty);
    o.rebuild(t);
    assert!(o.positions.contains_key(&ids[99999]));
}
