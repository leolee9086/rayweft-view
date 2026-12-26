use super::*;
use glam::Mat4;
#[test]
fn tree_reparent_undo() -> anyhow::Result<()> {
    let mut w = World::new();
    let node = |parent| Node {
        source_index: 0,
        parent,
        local: Mat4::IDENTITY,
        global: Mat4::IDENTITY,
    };
    let p = w.spawn(node(None)).id();
    let c = w.spawn(node(Some(p))).id();
    let a = crate::transforms::Transforms;
    assert_eq!(Trees.get(&mut w).nodes[&p].children, [c]);
    a.reparent(&mut w, c, None)?;
    assert_eq!(Trees.get(&mut w).roots.len(), 2);
    a.undo(&mut w)?;
    assert_eq!(Trees.get(&mut w).roots, [p]);
    Ok(())
}

#[test]
fn checked_selection_survives_history_and_rejects_stale_batches() -> anyhow::Result<()> {
    let mut w = World::new();
    let t = crate::transforms::Transforms;
    let a = t.group(&mut w, None, "一")?;
    let b = t.group(&mut w, None, "二")?;
    let c = t.group(&mut w, None, "三")?;
    Trees.get(&mut w);
    Trees.select(&mut w, a)?;
    Trees.mark(&mut w, Marks::Toggle(b))?;
    assert_eq!(Trees.selected(&w), Some(a));
    t.delete_branch(&mut w, a, |_, _| Ok(()))?;
    assert_eq!(Trees.selected(&w), Some(b));
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [b]);
    let stamp = Trees.selection_revision(&w);
    assert!(Trees.mark(&mut w, Marks::Extend(vec![c, a])).is_err());
    assert_eq!(Trees.selection_revision(&w), stamp);
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [b]);
    t.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(Trees.selected(&w), Some(a));
    assert_eq!(Trees.members(&w).count(), 2);
    Trees.select(&mut w, a)?;
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [a]);
    t.replay_with(&mut w, true, |_, _| Ok(()))?;
    Trees.select(&mut w, c)?;
    t.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [c]);
    Ok(())
}
