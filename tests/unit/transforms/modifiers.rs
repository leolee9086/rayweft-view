use super::*;
use crate::{animation::Oscillation, transforms::TransformPlugin};
use anyhow::Result;
use glam::Vec3;
#[test]
fn hand_edit_cancels_resets_and_rolls_back() -> Result<()> {
    let mut w = World::new();
    let mut basis = Mat4::from_scale(Vec3::new(-2., 1., 3.));
    basis.y_axis.x = 0.25;
    let id = w
        .spawn(Node {
            source_index: 1,
            parent: None,
            local: basis,
            global: basis,
        })
        .id();
    Transforms.begin(&mut w, id)?;
    Transforms.translate_to(&mut w, Vec3::Y)?;
    assert_eq!(w.get::<TransformModifier>(id).unwrap().input(), basis);
    Transforms.cancel(&mut w)?;
    assert!(w.get::<TransformModifier>(id).is_none());
    let delta = Mat4::from_translation(Vec3::X);
    Transforms.world_batch(&mut w, &[id], delta, |_, _| Ok(()))?;
    let edited = delta * basis;
    assert_eq!(w.get::<TransformModifier>(id).unwrap().output(), edited);
    let api = Modifiers::default();
    assert!(
        api.reset(&mut w, id, |world, _| {
            ensure!(
                world.get::<Node>(id).unwrap().local == edited,
                "模拟渲染拒绝"
            );
            Ok(())
        })
        .is_err()
    );
    assert_eq!(w.get::<TransformModifier>(id).unwrap().input(), basis);
    api.reset(&mut w, id, |_, _| Ok(()))?;
    assert_eq!(w.get::<Node>(id).unwrap().local, basis);
    assert!(w.get::<TransformModifier>(id).is_none());
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<TransformModifier>(id).unwrap().output(), edited);
    Transforms.undo(&mut w)?;
    assert!(w.get::<TransformModifier>(id).is_none());
    Ok(())
}
#[test]
fn plugin_sampling_history_and_reload() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _service = mount!(TransformPlugin);
    let api = ctx.try_service::<Modifiers>()?;
    assert!(api.specs().is_empty());
    let plugin = mount!(Oscillation);
    let spec = api.specs().pop().unwrap();
    let mut w = World::new();
    let root = Transforms.group(&mut w, None, "楼层")?;
    let child = Transforms.group(&mut w, Some(root), "灯具")?;
    let pos = |w: &World, id: Entity| w.get::<Node>(id).unwrap().global.w_axis.truncate();
    Transforms.world_batch(&mut w, &[child], Mat4::from_translation(Vec3::Z), |_, _| {
        Ok(())
    })?;
    let mut layer = spec.defaults();
    api.configure(&mut w, root, layer.clone())?;
    layer.values = vec![0., 2., 0., 4.];
    api.configure(&mut w, child, layer.clone())?;
    let mut invalid = layer.clone();
    invalid.values[3] = 0.;
    assert!(api.configure(&mut w, root, invalid).is_err());
    let sample = |w: &mut World, seconds| {
        api.transport(w, Transport::Seek { seconds }, |_, ids| Ok(ids.len()))
    };
    assert_eq!(sample(&mut w, 1.)?, 2);
    assert_eq!(pos(&w, child), Vec3::new(1., 2., 1.));
    assert_eq!(sample(&mut w, 1.)?, 0);
    assert_eq!(sample(&mut w, 3.)?, 2);
    assert_eq!(pos(&w, child), Vec3::new(-1., -2., 1.));
    assert!(Transforms.undo(&mut w).is_err());
    assert_eq!(
        w.get::<Node>(child).unwrap().local.w_axis.truncate(),
        Vec3::Z
    );
    let mut reject = true;
    assert!(
        api.transport(&mut w, Transport::Seek { seconds: 1. }, |_, _| {
            ensure!(!std::mem::take(&mut reject), "模拟同步失败");
            Ok(())
        })
        .is_err()
    );
    assert_eq!(pos(&w, child), Vec3::new(-1., -2., 1.));
    assert_eq!(Modifiers::state(&w).seconds, 3.);
    rt.block_on(plugin.dispose())?;
    assert!(api.specs().is_empty());
    let stop = api.due(&w).unwrap();
    api.transport(&mut w, stop, |_, _| Ok(()))?;
    assert_eq!(pos(&w, child), Vec3::Z);
    assert!(!Modifiers::active(&w));
    let _again = mount!(Oscillation);
    Transforms.undo(&mut w)?;
    assert!(w.get::<Stack>(child).is_none());
    Transforms.redo(&mut w)?;
    assert_eq!(sample(&mut w, 1.)?, 2);
    assert_eq!(pos(&w, child), Vec3::new(1., 2., 1.));
    api.transport(&mut w, Transport::Stop, |_, _| Ok(()))?;
    layer.enabled = false;
    api.configure(&mut w, child, layer)?;
    sample(&mut w, 1.)?;
    assert_eq!(pos(&w, child), Vec3::X + Vec3::Z);
    api.transport(&mut w, Transport::Stop, |_, _| Ok(()))?;
    api.remove(&mut w, child, &spec.key)?;
    assert!(w.get::<Stack>(child).is_none());
    Transforms.undo(&mut w)?;
    assert!(!w.get::<Stack>(child).unwrap().layers()[0].enabled);
    Ok(())
}
