use cordis::{Context, Plugin, PreparedPlugin};
use cordis_commands::{Commands, Only, Output, Source::*};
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
            pattern,
            move |p: Action| async move {
                assert_eq!(flag, p.state.pick);
                Ok(Output::Json(json!(flag)))
            },
        )?;
    }
    assert_eq!(bus.list(Automation).len(), 1);
    assert!(
        bus.register(&ctx, "pointer", "指针", |_: Action| async {
            Ok(Output::Json(json!(null)))
        })
        .is_err()
    );
    for source in [Local, Automation] {
        for flag in [false, true] {
            assert!(
                matches!(bus.call(source,"pointer",json!({"state":{"pick":flag}})).await?,Output::Json(v) if v==flag)
            );
        }
        let shown = bus.list(source).pop().unwrap();
        for pick in [true, false] {
            assert!(
                matches!(bus.call_listed(source, &shown, json!({"state":{"pick":pick}})).await?, Output::Json(v) if v==pick)
            );
        }
        assert!(
            bus.call(source, "pointer", json!({"state":{}}))
                .await
                .is_err()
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
        bus.register(&ctx, "echo", "共享命令", |a: Args| async move {
            Ok(Output::Json(json!(a.value)))
        })
        .map_err(std::io::Error::other)
    }
}
#[tokio::test]
async fn shared_by_default_and_disposed_together() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let mut changes = bus.subscribe();
    let h = ctx
        .spawn(PreparedPlugin::from_input(Example, bus.clone()))
        .await?;
    assert!(changes.has_changed()?);
    changes.borrow_and_update();
    let args = json!({"value":42});
    let local = bus.list(Local);
    let remote = bus.list(Automation);
    assert!(Arc::ptr_eq(&local[0], &remote[0]));
    assert!(local[0].only.is_none() && local[0].accepts_json());
    for source in [Local, Automation] {
        assert!(matches!(bus.call(source,"echo",args.clone()).await?,Output::Json(v) if v==42));
        assert!(
            bus.call(source, "echo", json!({"value":true}))
                .await
                .is_err()
        );
        let only = Only {
            source,
            reason: "测试来源重叠",
        };
        assert!(
            bus.register_only(&ctx, "echo", "共享命令", only, |_: Args| async {
                Ok(Output::Json(json!(false)))
            })
            .is_err()
        );
    }
    assert!(!changes.has_changed()?);
    h.dispose().await?;
    assert!(changes.has_changed()?);
    for source in [Local, Automation] {
        assert!(bus.list(source).is_empty());
        assert!(bus.call(source, "echo", args.clone()).await.is_err());
    }
    let replacement = ctx
        .spawn(PreparedPlugin::from_input(Example, bus.clone()))
        .await?;
    assert!(
        bus.call_listed(Local, &local[0], args.clone())
            .await
            .is_err()
    );
    let fresh = bus.list(Local).pop().unwrap();
    assert!(matches!(bus.call_listed(Local, &fresh, args).await?, Output::Json(v) if v==42));
    replacement.dispose().await?;
    Ok(())
}

#[tokio::test]
async fn explicit_exceptions_are_enforced_for_discovery_and_execution()
-> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let changes = bus.subscribe();
    let run = |a: Args| async move { Ok(Output::Json(json!(a.value))) };
    let blank = Only {
        source: Automation,
        reason: "  \t",
    };
    assert!(
        bus.register_only(&ctx, "remote", "诊断", blank, run)
            .is_err()
    );
    assert!(
        bus.register_local_only(&ctx, "hold", "持续按下", "", 7_u8)
            .is_err()
    );
    assert!(!changes.has_changed()?);
    for (source, other, name, reason) in [
        (Automation, Local, "remote", "仅传输层可读"),
        (Local, Automation, "window", "依赖本机授权"),
    ] {
        let only = Only { source, reason };
        bus.register_only(&ctx, name, "诊断", only, run)?;
        assert_eq!(
            bus.list(source)
                .iter()
                .find(|r| r.name == name)
                .unwrap()
                .only,
            Some(only)
        );
        assert!(!bus.list(other).iter().any(|r| r.name == name));
        assert!(bus.call(other, name, json!({"value":1})).await.is_err());
        assert!(
            matches!(bus.call(source, name, json!({"value":1})).await?, Output::Json(v) if v==1)
        );
    }
    bus.register_local_only(&ctx, "hold", "持续按下", "依赖物理键释放", 7_u8)?;
    let hold = bus
        .list(Local)
        .into_iter()
        .find(|r| r.name == "hold")
        .unwrap();
    assert!(!hold.accepts_json());
    assert_eq!(hold.local::<u8>(), Some(&7));
    assert!(!bus.list(Automation).iter().any(|r| r.name == "hold"));
    for source in [Local, Automation] {
        assert!(bus.call(source, "hold", json!({})).await.is_err());
    }
    Ok(())
}
