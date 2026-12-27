//! 只替换事件投递端；服务、面板声明、命令路由和卸载均走产品装配路径。
use super::*;
use crate::panel_host::{Builtins, Host, HostPlugin};
use crate::{Bridge, MaterialPlugin, MaterialServices, PanelClient, PanelPlugin};
use cordis_commands::Source::{self, Automation, Local};
use rayweft_material_api::Materials;

fn names(bus: &Commands, source: Source) -> Vec<&'static str> {
    bus.list(source)
        .iter()
        .filter(|r| r.name.starts_with("material_"))
        .map(|r| r.name)
        .collect()
}

#[tokio::test]
async fn material_providers_follow_services() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let main = Main(Arc::new(|_| anyhow::bail!("未连接窗口")));
    let registry = ctx
        .spawn(PreparedPlugin::from_input(HostPlugin, ()))
        .await?;
    let builtins = ctx.spawn(PreparedPlugin::from_input(Builtins, ())).await?;
    let windows = Host::new(ctx.try_service()?);
    let mut services = MaterialServices::default();
    let absent = install_materials(&ctx, &bus, &main, &services).await?;
    assert!(absent.is_empty());
    assert!(windows.registered("tree") && !windows.registered("material"));
    assert!(names(&bus, Automation).is_empty() && names(&bus, Local).is_empty());

    let editor = ctx
        .spawn(PreparedPlugin::from_input(MaterialPlugin, ()))
        .await?;
    services.bridge = Some(ctx.try_service::<Bridge>()?);
    let edits = ["material_emission", "material_history", "material_list"];
    let history = || {
        bus.call(
            Automation,
            "material_history",
            json!({"document": 1, "redo": false}),
        )
    };
    let only_edits = install_materials(&ctx, &bus, &main, &services).await?;
    assert_eq!(names(&bus, Automation), edits);
    assert_eq!(names(&bus, Local), edits);
    assert!(!windows.registered("material"));
    // 命令已走到事件线程投递处。无窗口时必须返回真实失败，不能报成功或未知命令。
    assert_eq!(history().await.err().unwrap().to_string(), "未连接窗口");
    for provider in only_edits.into_iter().rev() {
        provider.dispose().await?;
    }
    assert!(names(&bus, Automation).is_empty());

    let panel = ctx
        .spawn(PreparedPlugin::from_input(
            PanelPlugin,
            ctx.try_service::<Materials>()?,
        ))
        .await?;
    services.panel = Some(ctx.try_service::<PanelClient>()?);
    let mut providers = install_materials(&ctx, &bus, &main, &services).await?;
    let check_inspector = || {
        assert!(windows.registered("material"));
        assert_eq!(
            names(&bus, Automation),
            [
                "material_cancel",
                "material_emission",
                "material_history",
                "material_list",
                "material_panel",
                "material_pointer"
            ]
        );
        let bindings: Vec<_> = bus
            .list(Local)
            .into_iter()
            .filter(|r| r.local::<Binding>().is_some())
            .map(|r| r.name)
            .collect();
        assert_eq!(
            bindings,
            [
                "material_bucket",
                "material_cancel",
                "material_paint",
                "material_pointer"
            ]
        );
    };
    check_inspector();
    providers.pop().unwrap().dispose().await?;
    assert!(windows.registered("tree") && !windows.registered("material"));
    assert_eq!(names(&bus, Automation), edits);
    assert_eq!(names(&bus, Local), edits);
    assert_eq!(history().await.err().unwrap().to_string(), "未连接窗口");

    let remounted = ctx
        .spawn(PreparedPlugin::from_input(
            Provider(inspector::register),
            (bus.clone(), main.clone()),
        ))
        .await?;
    check_inspector();
    remounted.dispose().await?;
    assert!(!windows.registered("material"));
    for provider in providers.into_iter().rev() {
        provider.dispose().await?;
    }
    assert!(bus.list(Automation).is_empty() && bus.list(Local).is_empty());
    assert!(history().await.is_err());
    panel.dispose().await?;
    editor.dispose().await?;
    builtins.dispose().await?;
    registry.dispose().await?;
    Ok(())
}
