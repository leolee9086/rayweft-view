use super::*;

#[test]
fn panels_follow_cordis_lifetime() -> Result<()> {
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
    let _host = mount!(HostPlugin);
    let api = ctx.try_service::<Panels>()?;
    assert!(api.snapshot().is_empty());
    let first = mount!(Builtins);
    let pinned = api.snapshot();
    let expected = [
        "browser",
        "environment",
        "material",
        "photo",
        "plugins",
        "properties",
        "shortcuts",
        "tools",
        "tree",
    ];
    assert!(pinned.keys().copied().eq(expected));
    assert!(api.register(&ctx, pinned["tree"]).is_err());
    rt.block_on(first.dispose())?;
    assert!(api.snapshot().is_empty());
    assert!(pinned.keys().copied().eq(expected));
    let second = mount!(Builtins);
    assert!(api.snapshot().keys().copied().eq(expected));
    rt.block_on(second.dispose())?;
    Ok(())
}
