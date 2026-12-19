use super::*;
use crate::hierarchy::Trees;
#[test]
fn chinese_subtree_history_and_rollback() -> Result<()> {
    let mut w = World::new();
    let root = Transforms.group(&mut w, None, "一楼")?;
    let child = Transforms.group(&mut w, Some(root), " 书房 ")?;
    Transforms.rename(&mut w, child, "书房 · 吊灯")?;
    assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房 · 吊灯");
    assert!(Transforms.rename(&mut w, child, " ").is_err());
    assert!(
        Transforms
            .delete_branch::<()>(&mut w, root, |_, _| anyhow::bail!("渲染拒绝"))
            .is_err()
    );
    assert_eq!(Trees.get(&mut w).nodes[&root].children, [child]);
    Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
    assert!(Trees.get(&mut w).nodes.is_empty());
    // 撤销删除后直接再删，切断旧重做分支时不得释放刚停放的节点。
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
    for redo in [false, true, false, false] {
        Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
    }
    assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房");
    assert_eq!(w.get::<Node>(child).unwrap().parent, Some(root));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.rename(&mut w, root, "起居室")?;
    assert!(w.get_entity(child).is_err());
    Ok(())
}
