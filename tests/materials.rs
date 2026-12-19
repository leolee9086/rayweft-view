use bevy_ecs::world::World;
use cordis::{Context, PreparedPlugin};
use rayweft_view::materials::{Edit, Editor, Layer, MaterialPlugin};
use threert_render::live::{SurfaceFactors, SurfaceId};
const BASE: SurfaceFactors = SurfaceFactors {
    color: [1.; 3],
    metallic: 0.,
    roughness: 0.8,
};
#[tokio::test]
async fn plugin_lifetime() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    assert!(
        ctx.try_service::<rayweft_material_api::Materials>()
            .is_err()
    );
    let plugin = ctx
        .spawn(PreparedPlugin::from_input(MaterialPlugin, ()))
        .await?;
    assert!(ctx.try_service::<rayweft_material_api::Materials>().is_ok());
    plugin.dispose().await?;
    assert!(
        ctx.try_service::<rayweft_material_api::Materials>()
            .is_err()
    );
    Ok(())
}
#[test]
fn toggle_reset_and_rollback() -> anyhow::Result<()> {
    let mut world = World::new();
    let id = SurfaceId::Model("demo".into(), 3);
    Editor.attach(&mut world, vec![(id.clone(), BASE)]);
    let mut layer = world.resource_mut::<Layer>();
    let value = SurfaceFactors {
        metallic: 0.94,
        ..BASE
    };
    assert!(
        layer
            .apply(Edit::Set(0, value), |_| anyhow::bail!("backend rejected"))
            .is_err()
    );
    assert!(layer.overrides().is_empty());
    assert!(
        layer
            .apply(
                Edit::Set(
                    0,
                    SurfaceFactors {
                        metallic: f32::NAN,
                        ..BASE
                    }
                ),
                |_| panic!()
            )
            .is_err()
    );
    layer.apply(Edit::Set(0, value), |rows| {
        assert_eq!(rows, &[(id.clone(), value)]);
        Ok(())
    })?;
    for (on, expected) in [(false, BASE), (true, value)] {
        layer.apply(Edit::Enable(on), |rows| {
            assert_eq!(rows, &[(id.clone(), expected)]);
            Ok(())
        })?;
        assert_eq!(layer.overrides().is_empty(), !on);
    }
    layer.apply(Edit::ResetAll, |rows| {
        assert_eq!(rows, &[(id, BASE)]);
        Ok(())
    })?;
    assert!(layer.overrides().is_empty());
    Ok(())
}

#[path = "unit/material_hit.rs"]
mod material_hit;
