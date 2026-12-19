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
