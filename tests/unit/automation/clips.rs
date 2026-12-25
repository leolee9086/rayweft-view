//! 真实 Cordis 裁剪命令注册、过滤语义和卸载后的文档历史。
use super::*;
use crate::automation::Provider;
use bevy_ecs::world::World;
use cordis::PreparedPlugin;
use cordis_commands::Source::{Automation, Local};
use glam::{Mat4, Vec3};
use rayweft_view::clipping::Visibility;
use rayweft_view::scene::{Geometry, Node, Primitive};
use rayweft_view::transforms::{SceneChange, Transforms, clips::clip};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Document(Arc<Mutex<World>>);

impl EntityAccess for Document {
    async fn read<T: Send + 'static>(
        &self,
        document: u64,
        handle: String,
        read: impl FnOnce(&World, bevy_ecs::entity::Entity) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        assert_eq!(document, 1);
        let world = self.0.lock().unwrap();
        read(&world, Transforms.resolve(&world, &handle)?)
    }

    async fn submit(
        &self,
        document: u64,
        operation: rayweft_view::transforms::operation::Operation,
    ) -> Result<Output> {
        assert_eq!(document, 1);
        let mut world = self.0.lock().unwrap();
        let outcome = operation.execute(&Transforms, &mut world, &mut |_, change| {
            assert!(matches!(
                change,
                SceneChange::Inserted(_) | SceneChange::Clip(_)
            ));
            Ok((1, false))
        })?;
        let (updated, rebuilt) = outcome.update;
        let mut result = json!({
            "document": document,
            "updated": updated,
            "rebuilt": rebuilt,
        });
        // 生产宿主会把创建结果交给实体树；测试文档也保留同一回执契约。
        if let Some(id) = outcome.created {
            result["entity"] = json!(id.to_bits().to_string());
        }
        Ok(Output::Json(result))
    }
}

fn scene() -> (World, String, String) {
    let mut world = World::new();
    let geometry = Geometry(
        vec![Primitive {
            positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            color: [1.; 4],
            image: None,
            material: None,
        }]
        .into(),
    );
    let spawn = |world: &mut World, z: f32| {
        world
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: Mat4::from_translation(Vec3::Z * z),
                    global: Mat4::from_translation(Vec3::Z * z),
                },
                geometry.clone(),
            ))
            .id()
    };
    let near = spawn(&mut world, -2.).to_bits().to_string();
    let far = spawn(&mut world, -4.).to_bits().to_string();
    (world, near, far)
}

fn json_result(output: Output) -> Value {
    match output {
        Output::Json(value) => value,
        _ => panic!("裁剪命令应返回 JSON"),
    }
}

fn clip_config(near: &str, far: &str) -> Value {
    json!({
        "enabled": true,
        "lower": [-2.0, -2.0, -5.0],
        "upper": [2.0, 2.0, -3.0],
        "filter": {
            "include": [near, far],
            "exclude": []
        }
    })
}

#[tokio::test]
async fn clip_commands_cover_create_get_edit_and_filter_semantics() -> Result<(), cordis::BoxError>
{
    let (world, near, far) = scene();
    let doc = Document(Arc::new(Mutex::new(world)));
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let provider = ctx
        .spawn(PreparedPlugin::from_input(
            Provider(register::<Document>),
            (bus.clone(), doc.clone()),
        ))
        .await?;

    assert_eq!(
        bus.list(Automation)
            .iter()
            .map(|command| command.name)
            .collect::<Vec<_>>(),
        ["clip_create", "clip_edit", "clip_get"]
    );
    assert_eq!(bus.list(Local).len(), 3);

    let created = json_result(
        bus.call(
            Automation,
            "clip_create",
            json!({
                "document": 1,
                "name": "前片裁剪",
                "position": [0.0, 0.0, 0.0],
                "config": clip_config(&near, &far)
            }),
        )
        .await?,
    );
    let entity = created["entity"]
        .as_str()
        .expect("创建回执缺少 entity")
        .to_owned();
    assert_eq!(created["document"], 1);
    assert_eq!(created["updated"], 1);
    assert_eq!(created["rebuilt"], false);

    let queried = json_result(
        bus.call(
            Automation,
            "clip_get",
            json!({"document": 1, "entity": entity}),
        )
        .await?,
    );
    assert_eq!(queried["enabled"], true);
    assert_eq!(queried["lower"], json!([-2.0, -2.0, -5.0]));
    assert_eq!(queried["upper"], json!([2.0, 2.0, -3.0]));
    let mut ordered = vec![near.clone(), far.clone()];
    ordered.sort_unstable();
    assert_eq!(queried["filter"]["include"], json!(ordered));
    assert_eq!(queried["filter"]["exclude"], json!([]));

    // 创建时两块都在名单中：近板 z=-2 在框外，远板 z=-4 在框内。
    {
        let world = doc.0.lock().unwrap();
        let visibility = world.resource::<Visibility>();
        let near_id = Transforms.resolve(&world, &near)?;
        let far_id = Transforms.resolve(&world, &far)?;
        assert!(!visibility.contains(near_id, Vec3::new(0., 0., -2.)));
        assert!(visibility.contains(far_id, Vec3::new(0., 0., -4.)));
    }

    let changed = json_result(
        bus.call(
            Automation,
            "clip_edit",
            json!({
                "document": 1,
                "entity": entity,
                "edit": {
                    "filter": {
                        "include": [near, far],
                        "exclude": [near]
                    }
                }
            }),
        )
        .await?,
    );
    assert_eq!(changed["updated"], 1);
    let edited = json_result(
        bus.call(
            Automation,
            "clip_get",
            json!({"document": 1, "entity": entity}),
        )
        .await?,
    );
    assert_eq!(edited["filter"]["include"], json!(ordered));
    assert_eq!(edited["filter"]["exclude"], json!([near]));

    // include=[] 是明确空集；它不会退化成“全部”，因此任意实体点都不再受该框限制。
    bus.call(
        Automation,
        "clip_edit",
        json!({
            "document": 1,
            "entity": entity,
            "edit": {"filter": {"include": [], "exclude": []}}
        }),
    )
    .await?;
    {
        let world = doc.0.lock().unwrap();
        let visibility = world.resource::<Visibility>();
        let far_id = Transforms.resolve(&world, &far)?;
        assert!(visibility.contains(far_id, Vec3::ZERO));
    }

    let invalid = bus
        .call(
            Automation,
            "clip_edit",
            json!({
                "document": 1,
                "entity": entity,
                "edit": {"filter": {"include": ["不存在的几何句柄"]}}
            }),
        )
        .await;
    assert!(invalid.is_err());
    assert!(
        bus.call(
            Automation,
            "clip_get",
            json!({"document": 1, "entity": "无效实体"})
        )
        .await
        .is_err()
    );

    provider.dispose().await?;
    assert!(bus.list(Automation).is_empty() && bus.list(Local).is_empty());
    assert!(
        bus.call(
            Automation,
            "clip_get",
            json!({"document": 1, "entity": entity})
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn clip_provider_unload_keeps_history_and_fit_scene_creation() -> Result<(), cordis::BoxError>
{
    let (world, near, far) = scene();
    let doc = Document(Arc::new(Mutex::new(world)));
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let mount =
        || PreparedPlugin::from_input(Provider(register::<Document>), (bus.clone(), doc.clone()));
    let provider = ctx.spawn(mount()).await?;

    for invalid in [
        json!({"document":1,"name":"空","fit_and_bind":[]}),
        json!({"document":1,"name":"混用","fit_and_bind":[near],"config":{}}),
    ] {
        assert!(bus.call(Automation, "clip_create", invalid).await.is_err());
    }
    let bound = json_result(
        bus.call(
            Automation,
            "clip_create",
            json!({
                "document":1, "name":"绑定两板", "fit_and_bind":[near, far, near]
            }),
        )
        .await?,
    );
    {
        let w = doc.0.lock().unwrap();
        let id = Transforms.resolve(&w, bound["entity"].as_str().unwrap())?;
        assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.z, -3.);
        assert_eq!(
            clip(&w, id).unwrap().filter.include,
            Some(
                [
                    Transforms.resolve(&w, &near)?,
                    Transforms.resolve(&w, &far)?
                ]
                .into()
            )
        );
    }

    let by_target = json_result(
        bus.call(
            Automation,
            "clip_create",
            json!({
                "document":1, "name":"近板取尺寸，远板受裁", "fit_to":near,
                "config":{"filter":{"include":[far]}}
            }),
        )
        .await?,
    );
    {
        let world = doc.0.lock().unwrap();
        let id = Transforms.resolve(&world, by_target["entity"].as_str().unwrap())?;
        let config = clip(&world, id).unwrap();
        assert_eq!(world.get::<Node>(id).unwrap().global.w_axis.z, -2.);
        assert_eq!(
            config.filter.include.as_ref().unwrap(),
            &[Transforms.resolve(&world, &far)?].into()
        );
        assert!(config.shape.bounds().1[2].unwrap() < 0.1);
    }

    let created = json_result(
        bus.call(
            Automation,
            "clip_create",
            json!({"document": 1, "name": "自动包围"}),
        )
        .await?,
    );
    let entity = created["entity"]
        .as_str()
        .expect("自动创建回执缺少 entity")
        .to_owned();
    {
        let world = doc.0.lock().unwrap();
        let id = Transforms.resolve(&world, &entity)?;
        let config = clip(&world, id).expect("自动创建实体应带裁剪配置");
        let (lower, upper) = config.shape.bounds();
        assert!(lower.iter().all(Option::is_some));
        assert!(upper.iter().all(Option::is_some));
        assert!(lower.iter().zip(upper.iter()).all(|(lo, hi)| lo < hi));
    }

    // 先产生一个配置历史，再卸载 Provider；历史本身属于文档，不属于命令 Fiber。
    bus.call(
        Automation,
        "clip_edit",
        json!({"document": 1, "entity": entity, "edit": {"enabled": false}}),
    )
    .await?;
    provider.dispose().await?;
    assert!(bus.list(Automation).is_empty() && bus.list(Local).is_empty());

    {
        let mut world = doc.0.lock().unwrap();
        let id = Transforms.resolve(&world, &entity)?;
        assert!(!clip(&world, id).unwrap().enabled);
        Transforms.replay_with(&mut world, false, |_, change| {
            assert!(matches!(change, SceneChange::Clip(e) if e == id));
            Ok((1, false))
        })?;
        assert!(clip(&world, id).unwrap().enabled);
        Transforms.replay_with(&mut world, true, |_, change| {
            assert!(matches!(change, SceneChange::Clip(e) if e == id));
            Ok((1, false))
        })?;
        assert!(!clip(&world, id).unwrap().enabled);
    }

    let remounted = ctx.spawn(mount()).await?;
    assert_eq!(bus.list(Automation).len(), 3);
    let get_after_remount = bus
        .call(
            Automation,
            "clip_get",
            json!({"document": 1, "entity": entity}),
        )
        .await?;
    assert_eq!(json_result(get_after_remount)["enabled"], false);
    remounted.dispose().await?;
    Ok(())
}
