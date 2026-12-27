use super::*;
use cordis_commands::Source;

#[test]
fn brightness_shortcuts_keep_their_ids_and_default_keys() -> Result<()> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let main = Main(Arc::new(|_| anyhow::bail!("未连接窗口")));
    register(&ctx, &bus, &main)?;

    // 快捷键窗口与 viewer_shortcuts 共用本地绑定，已有自定义按键按命令名匹配。
    let routes = bus.list(Source::Local);
    for (name, title, keys) in [
        (
            "sky_darker",
            "降低照明亮度",
            vec![key(K::Minus), key(K::NumpadSubtract)],
        ),
        (
            "sky_brighter",
            "提高照明亮度",
            vec![key(K::Equal), key(K::Equal).with(SHIFT), key(K::NumpadAdd)],
        ),
    ] {
        let route = routes.iter().find(|r| r.name == name).expect(name);
        let remote = bus
            .list(Source::Automation)
            .into_iter()
            .find(|r| r.name == name)
            .expect(name);
        assert!(Arc::ptr_eq(route, &remote) && route.accepts_json());
        assert_eq!(route.schema["required"], json!(["document"]));
        let binding = route.local::<Binding>().expect(name);
        assert_eq!(route.description, title);
        assert_eq!(binding.title, title);
        assert_eq!(binding.defaults, keys);
    }
    Ok(())
}
