//! 真实命令路由和文件服务，只将主线程替换为能计数的事件接收端。
use super::*;
use cordis_commands::Source;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn duplicate_exports_do_not_request_the_scene() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let files = ctx
        .spawn(PreparedPlugin::from_input(crate::files::FilePlugin, ()))
        .await?;
    let bus = Arc::new(Commands::default());
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let host = Main(Arc::new(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        anyhow::bail!("场景线程不可用")
    }));
    let mut providers = Vec::new();
    for register in [import_model, scene] {
        providers.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(register),
                (bus.clone(), host.clone()),
            ))
            .await?,
        );
    }

    let dir = tempfile::tempdir()?;
    let mut results = Vec::new();
    for (command, ext, mut args) in [
        ("model_save", "usdz", json!({})),
        ("model_save", "usda", json!({"entities":["3"]})),
        ("model_save", "mtlx", json!({"material_row":0})),
        ("viewer_export_selection_svg", "svg", json!({})),
    ] {
        let existing = dir.path().join(format!("柜体.{ext}"));
        std::fs::write(&existing, b"original")?;
        args["document"] = json!(7);
        args["path"] = json!(existing);
        for source in [Source::Local, Source::Automation] {
            let error = bus.call(source, command, args.clone()).await.err().unwrap();
            results.push((ext, error.to_string()));
        }
        assert_eq!(std::fs::read(existing)?, b"original");
    }
    assert_eq!(requests.load(Ordering::Relaxed), 0, "{results:?}");
    for (ext, error) in results {
        assert!(
            error.contains(&format!("柜体.{ext}")) && error.contains("已存在"),
            "{error}"
        );
    }

    // 换一个空闲的名字应走到场景线程；场景失败不能占名或假报保存成功。
    let new = dir.path().join("另存.usdz");
    for expected in 1..=2 {
        let error = bus
            .call(
                Source::Automation,
                "model_save",
                json!({"document":7,"path":new}),
            )
            .await
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "场景线程不可用");
        assert_eq!(requests.load(Ordering::Relaxed), expected);
        assert!(!new.try_exists()?);
    }
    assert_eq!(dir.path().read_dir()?.count(), 4);
    for provider in providers.into_iter().rev() {
        provider.dispose().await?;
    }
    ctx.try_service::<crate::files::Files>()?.drain().await;
    files.dispose().await?;
    Ok(())
}
