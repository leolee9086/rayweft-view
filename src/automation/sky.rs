use super::*;
use crate::input::{Pulse, SHIFT};
pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    crate::browser::register(ctx, bus, move |action| {
        let h = h.clone();
        async move { h.ask(move |app| app.sky_command(action)).await }
    })?;
    Binding::on(
        "显示或隐藏环境参数",
        Scope::VIEW,
        Trigger::Press,
        [key(K::KeyH)],
        |a: &mut App, _| {
            if let Some(v) = &mut a.view {
                v.toggle_panel(false);
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "environment_panel")?;
    for (name, title, k, sign) in [
        ("sky_previous", "环境向左旋转", K::BracketLeft, -1.),
        ("sky_next", "环境向右旋转", K::BracketRight, 1.),
    ] {
        Binding::on(
            title,
            Scope::VIEW,
            Trigger::Press,
            [key(k)],
            move |a: &mut App, p| {
                if let Pulse::Press(n) = p
                    && let Some(mut l) = a.lighting.clone()
                {
                    l.yaw = (l.yaw + sign * 5. * n).rem_euclid(360.);
                    a.set_lighting(l);
                }
                Ok(())
            },
        )
        .mount(ctx, bus, name)?;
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
        Binding::on(
            title,
            Scope::VIEW,
            Trigger::Press,
            keys,
            move |a: &mut App, p| {
                if let Pulse::Press(n) = p
                    && let Some(mut l) = a.lighting.clone()
                {
                    l.ev = (l.ev + sign * 0.5 * n).clamp(-12., 12.);
                    a.set_lighting(l);
                }
                Ok(())
            },
        )
        .mount(ctx, bus, name)?;
    }
    Binding::on(
        "显示或隐藏背景",
        Scope::VIEW,
        Trigger::Press,
        [key(K::KeyB)],
        |a: &mut App, _| {
            if let Some(mut l) = a.lighting.clone() {
                l.visible = !l.visible;
                a.set_lighting(l);
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "sky_background")?;
    Binding::on(
        "开关环境主灯",
        Scope::VIEW,
        Trigger::Press,
        [key(K::KeyL)],
        |a: &mut App, _| {
            if let Some(mut l) = a.lighting.clone() {
                l.key = if l.key > 0. { 0. } else { 2.5 };
                a.set_lighting(l);
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "sky_light")
}

#[cfg(test)]
#[path = "../../tests/unit/automation/sky.rs"]
mod tests;
