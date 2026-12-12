use cordis::{Context, Plugin, PreparedPlugin};
use cordis_commands::{Commands, Output, Source::*};
use serde_json::json;
use std::sync::Arc;
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Args {
    value: u32,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Action {
    state: State,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct State {
    pick: bool,
}
#[tokio::test]
async fn same_name_nested_patterns() -> Result<(), cordis::BoxError> {
    use cordis_commands::Space;
    let bus = Arc::new(Commands::default());
    let ctx = Context::new();
    for flag in [true, false] {
        let pattern = Space::object([(
            "state",
            Space::object([("pick", Space::literal(flag).unwrap())]),
        )]);
        bus.split(
            &ctx,
            "pointer",
            "指针",
            (&[Local, Automation], pattern),
            move |p: Action| async move {
                assert_eq!(flag, p.state.pick);
                Ok(Output::Json(json!(flag)))
            },
        )?;
    }
    assert_eq!(bus.list(Automation).len(), 1);
    assert!(
        bus.register(&ctx, "pointer", "指针", &[Local], |_: Action| async {
            Ok(Output::Json(json!(null)))
        })
        .is_err()
    );
    for flag in [false, true] {
        assert!(
            matches!(bus.call(Automation,"pointer",json!({"state":{"pick":flag}})).await?,Output::Json(v) if v==flag)
        );
    }
    Ok(())
}
struct Example;
impl Plugin for Example {
    type Config = Arc<Commands>;
    type Input = Self::Config;
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, c: Self::Config) -> Result<Self::Input, Self::PrepareError> {
        Ok(c)
    }
    async fn apply(&self, ctx: Context, bus: &Self::Input) -> Result<(), Self::ApplyError> {
        bus.register(&ctx, "echo", "局部命令", &[Local], |a: Args| async move {
            Ok(Output::Json(json!(a.value)))
        })
        .map_err(std::io::Error::other)
    }
}
#[tokio::test]
async fn disjoint_and_dispose() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let mut changes = bus.subscribe();
    let h = ctx
        .spawn(PreparedPlugin::from_input(Example, bus.clone()))
        .await?;
    assert!(changes.has_changed()?);
    changes.borrow_and_update();
    let args = json!({"value":42});
    assert!(matches!(bus.call(Local,"echo",args.clone()).await?,Output::Json(v) if v==42));
    assert!(
        bus.call(Local, "echo", json!({"value":true}))
            .await
            .is_err()
    );
    assert!(bus.call(Automation, "echo", args.clone()).await.is_err());
    let run = |_: Args| async { Ok(Output::Json(json!(false))) };
    assert!(
        bus.register(&ctx, "echo", "重叠", &[Automation, Local], run)
            .is_err()
    );
    assert!(bus.list(Automation).is_empty());
    bus.register(&ctx, "echo", "另一来源", &[Automation], run)?;
    changes.borrow_and_update();
    h.dispose().await?;
    assert!(changes.has_changed()?);
    assert!(bus.list(Local).is_empty());
    assert!(matches!(bus.call(Automation,"echo",args).await?,Output::Json(v) if v==false));
    Ok(())
}
