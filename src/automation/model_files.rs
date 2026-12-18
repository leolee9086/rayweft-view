use super::*;
use crate::input::{CTRL, Gesture, SHIFT};
pub(crate) const PIN: Scope = Scope::region("placement.pin", "模型放置点");
pub(crate) const PROMPT: Scope = Scope::region("open.dialog", "打开模型对话框");
impl App {
    pub(crate) fn save_model_dialog(&self) -> Result<()> {
        let id = self.active.as_ref().context("等待模型")?.id;
        self.proxy
            .send_event(Message::Material(id, Edit::SaveModel))
            .map_err(|_| anyhow::anyhow!("窗口已关闭"))
    }
}
pub(super) fn register(ctx: &Context, bus: &Arc<Commands>) -> Result<()> {
    Binding::state(
        "拖动落点",
        PIN,
        Trigger::Drag,
        [mouse(M::Left)],
        Gesture::Start,
    )
    .mount(ctx, bus, "placement_drag")?;
    Binding::on(
        "取消打开模型",
        PROMPT,
        Trigger::Press,
        [key(K::Escape)],
        |a: &mut App, _| {
            if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut())
                && let Some(q) = &p.prompt
            {
                p.decision = Some((q.ticket, crate::model_queue::Choice::Cancel));
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "cancel_open")?;
    #[cfg(windows)]
    {
        Binding::on(
            "保存模型",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyS).with(CTRL | SHIFT)],
            |a: &mut App, _| a.save_model_dialog(),
        )
        .mount(ctx, bus, "model_save_dialog")?;
        Binding::on(
            "打开模型或全景",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyO).with(CTRL)],
            |app: &mut App, _| {
                if let Some(window) = &app.window
                    && let Some(path) = rfd::FileDialog::new()
                        .set_parent(window.as_ref())
                        .add_filter(
                            "Model or panorama",
                            &app.importer
                                .extensions()
                                .chain(["hdr", "exr"])
                                .collect::<Vec<_>>(),
                        )
                        .pick_file()
                {
                    app.open(path);
                }
                Ok(())
            },
        )
        .mount(ctx, bus, "file_open_dialog")?;
    }
    Ok(())
}
