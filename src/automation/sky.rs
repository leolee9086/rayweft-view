use super::*;
use crate::input::{Pulse, SHIFT};
pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    crate::browser::environment::register(ctx, bus, move |document, edit| {
        let h = h.clone();
        async move {
            h.ask(move |app| {
                ensure!(!app.loading, "等待场景就绪");
                let id = app.active.as_ref().context("等待文档")?.id;
                if edit.is_some() || document.is_some() {
                    ensure!(document == Some(id), "请核对当前 document，文档可能已切换");
                }
                let state = match edit {
                    Some(edit) => {
                        let next = edit.apply(app.lighting())?;
                        Some(app.set_lighting(next)?)
                    }
                    None => None,
                };
                Ok(crate::browser::environment::reply(
                    Some(id),
                    app.lighting(),
                    state,
                ))
            })
            .await
        }
    })?;
    let h = host.clone();
    crate::browser::register(ctx, bus, move |action| {
        let h = h.clone();
        async move { h.ask(move |app| app.sky_command(action)).await }
    })?;
    host.bind(
        ctx,
        bus,
        "environment_panel",
        Binding::on(
            "显示或隐藏环境参数",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyH)],
            |a: &mut App, _| {
                a.view.as_mut().context("等待窗口")?.toggle_panel(false);
                Ok(())
            },
        ),
        press,
    )?;
    for (name, title, k, sign) in [
        ("sky_previous", "环境向左旋转", K::BracketLeft, -1.),
        ("sky_next", "环境向右旋转", K::BracketRight, 1.),
    ] {
        host.bind(
            ctx,
            bus,
            name,
            Binding::on(
                title,
                Scope::VIEW,
                Trigger::Press,
                [key(k)],
                move |a: &mut App, p| {
                    if let Pulse::Press(n) = p {
                        let mut l = a.lighting().cloned().context("请先加载环境")?;
                        l.yaw = (l.yaw + sign * 5. * n).rem_euclid(360.);
                        a.set_lighting(l)?;
                    }
                    Ok(())
                },
            ),
            press_document,
        )?;
    }
    for (name, title, keys, sign) in [
        (
            "sky_darker",
            "降低照明亮度",
            vec![key(K::Minus), key(K::NumpadSubtract)],
            -1.,
        ),
        (
            "sky_brighter",
            "提高照明亮度",
            vec![key(K::Equal), key(K::Equal).with(SHIFT), key(K::NumpadAdd)],
            1.,
        ),
    ] {
        host.bind(
            ctx,
            bus,
            name,
            Binding::on(
                title,
                Scope::VIEW,
                Trigger::Press,
                keys,
                move |a: &mut App, p| {
                    if let Pulse::Press(n) = p {
                        let mut l = a.lighting().cloned().context("请先加载环境")?;
                        l.ev = (l.ev + sign * 0.5 * n).clamp(-12., 12.);
                        a.set_lighting(l)?;
                    }
                    Ok(())
                },
            ),
            press_document,
        )?;
    }
    host.bind(
        ctx,
        bus,
        "sky_background",
        Binding::on(
            "显示或隐藏背景",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyB)],
            |a: &mut App, _| {
                {
                    let mut l = a.lighting().cloned().context("请先加载环境")?;
                    l.visible = !l.visible;
                    a.set_lighting(l)?;
                }
                Ok(())
            },
        ),
        press_document,
    )?;
    host.bind(
        ctx,
        bus,
        "sky_light",
        Binding::on(
            "开关环境主灯",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyL)],
            |a: &mut App, _| {
                {
                    let mut l = a.lighting().cloned().context("请先加载环境")?;
                    l.key = if l.key > 0. { 0. } else { 2.5 };
                    a.set_lighting(l)?;
                }
                Ok(())
            },
        ),
        press_document,
    )
}

#[cfg(test)]
#[path = "../../tests/unit/automation/sky.rs"]
mod tests;
