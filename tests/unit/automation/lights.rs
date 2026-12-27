//! 真实 Cordis 注册和释放；测试只替换窗口的投递方式，保留生产命令与 Bevy 事务。
use super::*;
use crate::automation::Provider;
use bevy_ecs::{entity::Entity, world::World};
use cordis::PreparedPlugin;
use cordis_commands::Source::{Automation, Local};
use rayweft_view::transforms::{SceneChange, Transforms, lights::Lamp, operation::Operation};
use serde_json::json;
use std::sync::Mutex;
use threert_render::desc::Light;

#[derive(Clone)]
struct Document(Arc<Mutex<World>>);

impl EntityAccess for Document {
    async fn read<T: Send + 'static>(
        &self,
        document: u64,
        handle: String,
        read: impl FnOnce(&World, Entity) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        assert_eq!(document, 1);
        let w = self.0.lock().unwrap();
        read(&w, Transforms.resolve(&w, &handle)?)
    }

    async fn submit(&self, document: u64, operation: Operation) -> Result<Output> {
        assert_eq!(document, 1);
        let mut w = self.0.lock().unwrap();
        let (updated, rebuilt) = operation.run(&Transforms, &mut w, &mut |_, change| {
            assert!(matches!(change, SceneChange::Light(_)));
            Ok((1, false))
        })?;
        Ok(Output::Json(
            json!({"document": document, "updated": updated, "rebuilt": rebuilt}),
        ))
    }
}

/// 额外贡献一个不绑定按键的命令，不持有检查器、渲染器或 App。
fn halve(ctx: &Context, bus: &Arc<Commands>, selected: &(Document, Entity)) -> Result<()> {
    #[derive(Deserialize, JsonSchema)]
    struct Empty {}
    let (doc, id) = selected.clone();
    let world = doc.0.lock().unwrap().id();
    bus.register(ctx, "halve", "选中灯减半", move |_: Empty| {
        let doc = doc.clone();
        async move {
            doc.submit(
                1,
                Edit::Exposure { stops: -1. }.on(Target::Local(world, id)),
            )
            .await
        }
    })
}

#[tokio::test]
async fn commands_unload_without_losing_history() -> Result<(), cordis::BoxError> {
    let mut w = World::new();
    let id = Transforms.group(&mut w, None, "工作灯")?;
    let src = Light::Point {
        color: [0.8, 0.5, 0.2],
        intensity: 100.,
        cast_shadow: true,
        radius: 0.,
        range: 0.,
        volumetric_scattering: 0.3,
        specular_scale: 0.8,
    };
    w.entity_mut(id).insert(Lamp::new(&src));
    let doc = Document(Arc::new(Mutex::new(w)));
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let mount =
        || PreparedPlugin::from_input(Provider(register::<Document>), (bus.clone(), doc.clone()));
    let commands = ctx.spawn(mount()).await?;
    let shortcut = ctx
        .spawn(PreparedPlugin::from_input(
            Provider(halve),
            (bus.clone(), (doc.clone(), id)),
        ))
        .await?;
    let query = json!({"document": 1, "entity": id.to_bits().to_string()});
    let mut edit = query.clone();
    edit["edit"] = json!({"action": "exposure", "stops": 1});
    let get = || bus.call(Automation, "light_get", query.clone());
    bus.call(Local, "halve", json!({})).await?;
    assert!(
        matches!(get().await?, Output::Json(v) if v["values"]["intensity"] == 50. && v["initial"]["intensity"] == 100.)
    );
    assert!(bus.list(Automation).iter().any(|r| r.name == "halve"));
    shortcut.dispose().await?;
    assert!(bus.call(Automation, "halve", json!({})).await.is_err());
    assert!(bus.call(Local, "halve", json!({})).await.is_err());
    bus.call(Automation, "light_edit", edit.clone()).await?;
    assert!(matches!(get().await?, Output::Json(v) if v["values"]["intensity"] == 100.));
    commands.dispose().await?;
    assert!(bus.list(Automation).is_empty() && bus.list(Local).is_empty());
    assert!(get().await.is_err());
    assert!(bus.call(Automation, "light_edit", edit).await.is_err());
    {
        let mut w = doc.0.lock().unwrap();
        for (redo, expected) in [(false, 50.), (false, 100.), (true, 50.), (true, 100.)] {
            Transforms.replay_with(&mut w, redo, |_, event| {
                assert!(matches!(event, SceneChange::Light(e) if e == id));
                Ok(())
            })?;
            assert_eq!(Snapshot::read(&w, id).unwrap().values.intensity, expected);
        }
    }
    let again = ctx.spawn(mount()).await?;
    assert_eq!(bus.list(Automation).len(), 2);
    assert!(matches!(get().await?, Output::Json(v) if v["values"]["intensity"] == 100.));
    again.dispose().await?;
    Ok(())
}
