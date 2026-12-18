//! 窗口属性和自动化只分开处理输入，编辑与撤销都交给同一个灯光事务。
use super::*;
use rayweft_view::transforms::lights::{Edit as LightEdit, Lamp};
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    document: u64,
    entity: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Change {
    document: u64,
    entity: String,
    edit: LightEdit,
}
pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(ctx,"light_get","查询灯种、强度单位、色温和有效线性光色。返回当前及初始参数。",SHARED,move |q:Query|{
        let h=h.clone(); async move {h.ask(move |app| {
            let model=app.active.as_ref().context("等待文档")?; ensure!(model.id==q.document,"文档已切换");
            let w=&model._document.world; let id=app.transforms.resolve(w,&q.entity)?;
            let lamp=w.get::<Lamp>(id).context("请选择灯光实体")?;
            let web=w.get::<rayweft_view::light_rig::Distribution>(id);
            Ok(Output::Json(json!({"document":q.document,"entity":q.entity,"kind":lamp.kind(),"unit":lamp.kind().unit(),
                "values":lamp.values(),"initial":lamp.initial(),"emission_color":lamp.values().emission_color(),
                "profile_curves":web.map_or(0,|d|d.curves.len()),"peak_cd":web.map(|d|d.peak_cd)})))
        }).await}
    })?;
    let h = host.clone();
    bus.register(
        ctx,
        "light_edit",
        "set 修改指定灯光属性，kelvin 与线性 color 互斥。reset 恢复导入值。支持撤销。",
        SHARED,
        move |q: Change| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let api = app.transforms.clone();
                    execute_transform(app, q.document, &api, Action::Light(q.entity, q.edit))
                })
                .await
            }
        },
    )
}

pub(super) fn sync(
    view: &mut crate::Viewport,
    w: &mut bevy_ecs::world::World,
    id: bevy_ecs::entity::Entity,
    warning: &mut Option<String>,
) -> Result<(usize, bool)> {
    // 在异步建场之前只改文档，首次挂接会使用编辑后的数值。
    if let Some(trace) = view.trace.as_mut().or(view.detached.as_mut()) {
        let rebuilt = trace.sync_light(w, id)?;
        if rebuilt && let Err(e) = rayweft_view::materials::rebind(w, trace) {
            *warning = Some(format!("灯光已更新，材质恢复失败：{e:#}"));
        }
        return Ok((1, rebuilt));
    }
    Ok((1, false))
}
