//! 贡献者之间没有调用依赖。仅宿主桥负责把工作送回拥有 ECS 和 GPU 的线程。
pub(crate) mod camera;
pub(crate) mod inspector;
pub(crate) mod model_files;
pub(crate) mod navigation;
mod sky;
use crate::input::{Binding, Pulse, Scope, Trigger, key, mouse};
use winit::{event::MouseButton as M, keyboard::KeyCode as K};
mod clips;
mod collab;
mod documents;
mod lights;
mod material;
mod modifiers;
use super::{App, Message};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, FiberHandle, Plugin, PreparedPlugin};
use cordis_commands::{CommandPlugin, Commands, Output};
pub(crate) use modifiers::stop as stop_animation;
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;
use winit::event_loop::EventLoopProxy;
pub(super) type Dispatch = Box<dyn FnOnce(&mut App) + Send>;
// 组合根提供事件线程投递端。命令只接触一次性的工作项，不依赖原生事件循环。
#[derive(Clone)]
pub(crate) struct Main(Arc<dyn Fn(Dispatch) -> Result<()> + Send + Sync>);
impl Main {
    /// 事件线程直接执行快捷键；两端的 JSON 调用投回此线程，执行同一个 Binding。
    /// 不接受模拟键码或任意输入注入，参数转换和文档约束由贡献者选择。
    pub(crate) fn bind<A: DeserializeOwned + JsonSchema + Send + 'static>(
        &self,
        ctx: &Context,
        bus: &Arc<Commands>,
        name: &'static str,
        binding: Binding,
        decode: impl Fn(A) -> Result<(Option<u64>, Pulse)> + Send + Sync + 'static,
    ) -> Result<()> {
        let host = self.clone();
        let endpoint = Arc::new(binding);
        bus.register_with_binding(
            ctx,
            name,
            endpoint.title,
            endpoint.clone(),
            move |args: A| {
                let host = host.clone();
                let binding = endpoint.clone();
                let decoded = decode(args);
                async move {
                    let (document, pulse) = decoded?;
                    host.ask(move |app| {
                        if let Some(id) = document {
                            ensure!(!app.loading, "等待场景就绪");
                            ensure!(app.active.as_ref().map(|m| m.id) == Some(id), "文档已切换");
                        }
                        binding.execute(app, pulse)?;
                        if let Some(window) = &app.window {
                            window.request_redraw();
                        }
                        Ok(Output::Json(
                            json!({"updated":true,"document":app.active.as_ref().map(|m|m.id)}),
                        ))
                    })
                    .await
                }
            },
        )
    }
    pub(crate) async fn ask<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut App) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        (self.0)(Box::new(move |app| {
            if !tx.is_closed() {
                let _ = tx.send(run(app));
            }
        }))?;
        tokio::time::timeout(std::time::Duration::from_secs(20), rx)
            .await
            .context("窗口响应超时")??
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}
pub(crate) fn press(_: Empty) -> Result<(Option<u64>, Pulse)> {
    Ok((None, Pulse::Press(1.)))
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DocumentPress {
    /// 当前文档号，切换场景后原请求失效。
    document: u64,
}
fn press_document(p: DocumentPress) -> Result<(Option<u64>, Pulse)> {
    Ok((Some(p.document), Pulse::Press(1.)))
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Capture {
    ui: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Orbit {
    /// 可传当前文档号防止换场景后误操作；旧调用可省略。
    document: Option<u64>,
    /// 水平增量（像素）
    dx: f32,
    /// 垂直增量（像素）
    dy: f32,
}
// 各贡献点只依赖本机命令表，各自装入独立的 Fiber；不持有窗口代理。
pub(crate) const VIEWPORT_MENUS: &[Provider<()>] = &[
    Provider(crate::selection_scope::navigation_menu),
    Provider(crate::viewport_context::edit_menu),
    Provider(crate::selection_save::origin_menu),
    #[cfg(windows)]
    Provider(crate::selection_save::save_menu),
    #[cfg(windows)]
    Provider(crate::selection_svg::svg_menu),
];

// 相同装配模板，不同 Fiber。任一贡献者卸载都只影响自己的命令。
pub(super) struct Provider<T>(pub(super) fn(&Context, &Arc<Commands>, &T) -> Result<()>);
impl<T: Send + Sync + 'static> Plugin for Provider<T> {
    type Config = (Arc<Commands>, T);
    type Input = Self::Config;
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, c: Self::Config) -> Result<Self::Input, Self::PrepareError> {
        Ok(c)
    }
    async fn apply(
        &self,
        ctx: Context,
        (commands, host): &Self::Input,
    ) -> Result<(), Self::ApplyError> {
        (self.0)(&ctx, commands, host).map_err(std::io::Error::other)
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TreeQuery {
    document: u64,
    open: Option<bool>,
    parent: Option<String>,
    select: Option<String>,
    search: Option<String>,
    offset: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PickNode {
    document: u64,
    pixel: [f32; 2],
    select: Option<bool>,
    markers: Option<bool>,
}
fn pick_node(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    let pick = Binding::on(
        "选择场景实体",
        navigation::SCENE,
        Trigger::Click,
        [mouse(M::Left)],
        |app: &mut App, _| app.selection_click(false),
    );
    bus.register_with_binding(
        ctx, "transform_pick", "按左上原点物理像素 [x,y] 查询最近几何与材质行，markers=true 优先选择视口图标，select=true 联动实体树",
        Arc::new(pick), move |p: PickNode| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    use crate::surface_pick::NodeHit;
                    let hit = app.pick_node(p.document, p.pixel, p.select.unwrap_or(false), p.markers.unwrap_or(false))?
                        .map(|(hit, editable)| match hit {
                            NodeHit::Marker(entity) => json!({
                                "entity": entity.to_bits().to_string(), "marker": true, "editable": editable,
                            }),
                            NodeHit::Surface(surface) => {
                                let hit = surface.geometry;
                                json!({
                                    "entity": hit.entity.to_bits().to_string(), "position": hit.position.to_array(),
                                    "distance": hit.distance, "editable": editable,
                                    "material_row": surface.material_row,
                                })
                            }
                        });
                    Ok(Output::Json(json!({"document":p.document,"hit":hit})))
                }).await
            }
        },
    )
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WindowCommand {
    key: Option<String>,
    open: Option<bool>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ModelAction {
    Drop,
    Open,
    Choose,
    Reposition,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ModelImport {
    action: ModelAction,
    path: Option<std::path::PathBuf>,
    pixel: Option<[f32; 2]>,
    ticket: Option<u64>,
    choice: Option<crate::model_queue::Choice>,
}
fn import_model(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    model_files::register(ctx, bus, host)?;
    let h = host.clone();
    bus.register(ctx,"model_import","模型队列。drop 可传视口物理像素 pixel 指定落点。open 用原坐标打开。choose 按提示选择。reposition 用 ticket 与 pixel 调整加载中定位框。",move |p:ModelImport| {
        let h=h.clone();async move{h.ask(move |app|{
        match (p.action,p.path,p.ticket,p.choice,p.pixel) {
            (ModelAction::Choose,None,Some(ticket),Some(choice),None)=>app.decide(ticket,choice)?,
            (ModelAction::Reposition,None,Some(ticket),None,Some(pixel))=>app.adjust_placement(ticket,pixel)?,
            (action @ (ModelAction::Drop|ModelAction::Open),Some(path),None,None,pixel)=>{
                ensure!(path.is_absolute(),"请使用模型绝对路径");
                let open = matches!(action,ModelAction::Open);
                ensure!(!open || pixel.is_none(),"打开新文档不接受落点");
                let anchor = if app.active.is_some(){pixel.map(|p|app.anchor(p)).transpose()?}else{None};
                app.enqueue_at(path,open,anchor);
            }
            _=>anyhow::bail!("drop/open 需要 path，choose 需要 ticket 和 choice，reposition 需要 ticket 和 pixel"),
            }
            Ok(Output::Json(app.import_state()))
        }).await}
    })
}
fn windows(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    crate::panel_host::register_inputs(ctx, bus, host)?;
    let h = host.clone();
    bus.register(
        ctx,
        "viewer_shortcuts",
        "从本地命令路由查询当前和默认键鼠绑定",
        move |_: Empty| {
            let h = h.clone();
            async move {
                h.ask(|a| {
                    a.refresh_inputs();
                    Ok(Output::Json(a.input.describe()))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "viewer_panels",
        "查询独立面板及绘制次数；key 与 open 设置窗口开关，requested 为请求，open 为实际状态",
        move |p: WindowCommand| {
            let h = h.clone();
            async move {
                h.ask(move |app| Ok(Output::Json(app.panel_command(p.key.as_deref(), p.open)?)))
                    .await
            }
        },
    )
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TreeCommand {
    document: u64,
    edit: crate::outliner::TreeEdit,
}
fn hierarchy(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let api = ctx.try_service::<rayweft_view::hierarchy::Trees>()?;
    let h = host.clone();
    bus.register(ctx,"entity_edit","场景树编辑。create 创建组合，rename 改名，delete 删除整枝，reparent 改挂，省略父节点表示根层",move|p:TreeCommand|{
        let h=h.clone();
        async move{h.ask(move|app|{let api=app.transforms.clone(); execute_transform(app,p.document,&api,p.edit.action())}).await}
    })?;
    let h = host.clone();
    bus.register(ctx,"entity_tree","独立树窗：open 申请开关，parent 查询直接子节点，search 按中文名称或编号递归查询，select 定位实体，offset 分页",move|p:TreeQuery|{let h=h.clone();
let api=api.clone();async move{h.ask(move|app|{let m=app.active.as_mut().context("等待场景")?;ensure!(m.id==p.document,"文档已切换");
let t=api.get(&mut m._document.world);
let parse=|s:String|->Result<bevy_ecs::entity::Entity>{let id=bevy_ecs::entity::Entity::try_from_bits(s.parse()?).context("无效实体")?;ensure!(t.nodes.contains_key(&id),"实体已失效");
Ok(id)};
let parent=p.parent.map(parse).transpose()?;
let select=p.select.map(parse).transpose()?;
let matches=p.search.as_deref().filter(|s|!s.trim().is_empty()).map(|s|t.search(parent,s));
let rows=matches.as_ref().unwrap_or_else(||parent.map_or(&t.roots,|id|&t.nodes[&id].children));
let offset=p.offset.unwrap_or(0);
let nodes=rows.iter().skip(offset).take(128).map(|id|{let n=&t.nodes[id];json!({"entity":id.to_bits().to_string(),"name":n.name.as_ref(),"children":n.children.len(),"parent":n.parent.map(|e|e.to_bits().to_string()),"mesh":n.mesh})}).collect::<Vec<_>>();
let total=rows.len();
let rev=t.revision;
let editable=select.map(|id|app.select_node(id)).transpose()?;
let o=&mut app.outliner;if let Some(open)=p.open{o.open=open;}Ok(Output::Json(json!({"document":p.document,"open":app.windows.open("tree"),"frames":app.windows.frames("tree"),"revision":rev,"nodes":nodes,"total":total,"editable":editable,"selected":api.selected(&app.active.as_ref().unwrap()._document.world).map(|e|e.to_bits().to_string())}))) }).await}})
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OverlaySwitch {
    enabled: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SelectionSvg {
    document: u64,
    path: std::path::PathBuf,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenderMode {
    document: u64,
    rt: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InsertIes {
    document: u64,
    path: std::path::PathBuf,
    position: [f32; 3],
}
fn ies(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    let api = ctx.try_service::<rayweft_view::light_rig::PhotometricLights>()?;
    let files = ctx.try_service::<crate::files::Files>()?;
    bus.register(ctx, "ies_add", "在当前文档添加独立 IES 灯，path 为绝对路径，position 为世界坐标米；默认向下，bound 表示渲染绑定", move |p: InsertIes| {
        let h=h.clone();
        let api=api.clone();
        let files=files.clone();
        async move {
            ensure!(p.path.is_absolute(),"请使用绝对路径");
            let origin=h.ask(move|app| {
                ensure!(!app.loading && app.active.as_ref().is_some_and(|m|m.id==p.document),"文档已切换");
                Ok(app.file_origin())
            }).await?;
            let path=p.path.clone();
            let profile=files.run(crate::files::Lane::Read,move||api.load(&path)).await?;
            h.ask(move|app| {
                ensure!(origin.current(app.file_origin(),app.loading),"场景已重新载入");
                Ok(Output::Json(app.insert_ies(p.document,p.path,profile,p.position.into())?))
            }).await
        }
    })
}
fn scene(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    let files = ctx.try_service::<crate::files::Files>()?;
    bus.register(
        ctx,
        "viewer_export_selection_svg",
        "导出当前选中模型及子层级的七视图 SVG（绝对新路径，不覆写；只计算几何遮挡）",
        move |args: SelectionSvg| {
            let h = h.clone();
            let files = files.clone();
            async move {
                let SelectionSvg { document, path } = args;
                let snapshot = h.ask(move |app| app.svg_selection(document));
                files
                    .export_new(path, snapshot, move |snapshot, target| {
                        let report = snapshot.publish(target)?;
                        Ok(Output::Json(json!({
                            "document":document, "path":target.path(), "views":7,
                            "triangles":report.triangles, "segments":report.segments
                        })))
                    })
                    .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "viewer_status_overlay",
        "显示或隐藏主视口的帧率读数",
        move |args: OverlaySwitch| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let view = app.view.as_mut().context("等待主视口")?;
                    ensure!(view.panel.is_some(), "当前没有视口界面");
                    if view.overlay.enabled() != args.enabled {
                        view.overlay.set_enabled(args.enabled);
                        view.window.request_redraw();
                        app.windows.refresh("tools");
                    }
                    Ok(Output::Json(json!({"enabled":args.enabled})))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register_with_binding(
        ctx,
        "viewer_render_mode",
        "切换当前文档的光栅或光追显示，不改变实体编辑权限",
        Arc::new(Binding::on(
            "切换光追与光栅",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyR)],
            |a: &mut App, _| {
                let v = a.view.as_mut().context("等待窗口")?;
                v.set_display(!v.enabled, &a.active.as_ref().context("等待文档")?.title)?;
                Ok(())
            },
        )),
        move |p: RenderMode| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let model = app.active.as_ref().context("等待文档")?;
                    ensure!(p.document == model.id, "文档已切换");
                    let v = app.view.as_mut().context("等待窗口")?;
                    v.set_display(p.rt, &model.title)?;
                    Ok(Output::Json(json!({"rt":v.enabled})))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "viewer_snapshot",
        "当前文档、光追采样和检查器状态",
        move |_: Empty| {
            let h = h.clone();
            async move {
                h.ask(|app|{
        let view=app.view.as_ref();
        let panel=view.and_then(|v|v.panel.as_ref())
            .filter(|_|app.windows.registered("material"));
        let size=view.map(|v|v.window.inner_size());
        let state=panel.map(|p|json!({
            "open":p.material.open,"selected":p.material.selected,
            "picking":p.material.picking,"error":p.material.error
        }));
        Ok(Output::Json(json!({
            "instance":crate::window_group::instance(),"title_rgb":crate::window_group::rgb(),
                "imports":app.import_state(),
            "loading":app.loading,"document":app.active.as_ref().map(|m|m.id),
            "rt":view.is_some_and(|v|v.enabled&&v.trace.is_some()),
"raster_only":view.is_some_and(|v|v.raster_only()),
            "rt_parked": view.and_then(|v| v.trace.as_ref().or(v.detached.as_ref())).is_some_and(|t| t.parked()),
            "outline_texture_bytes": view.map(|v| v.outline_bytes()),
            "status_overlay": view.map(|v| json!({
                "enabled": v.overlay.enabled(), "fps": v.overlay.fps(),
                "presented": v.overlay.count(), "settled": v.enabled && v.trace.is_some() && v.settled()
            })),
            "samples":view.map(|v|v.samples),"size":size.map(|s|[s.width,s.height]),"panel":state
        })))
    }).await
            }
        },
    )
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Page {
    offset: Option<usize>,
}
use crate::transform_panel::Action;
use rayweft_view::transforms::PivotMode;
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Selection {
    document: u64,
    entities: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WorldNodes {
    document: u64,
    entities: Vec<String>,
    edit: rayweft_view::transforms::WorldEdit,
    #[serde(default)]
    pivot_mode: PivotMode,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ParentNode {
    document: u64,
    entity: String,
    parent: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PoseNode {
    document: u64,
    entity: String,
    edit: rayweft_view::transforms::PoseEdit,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveNode {
    document: u64,
    entity: String,
    position: [f32; 3],
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Replay {
    document: u64,
    redo: bool,
}

use crate::gizmos::{Gesture, Gizmos};
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BeginDrag {
    document: u64,
    entities: Vec<String>,
    constraint: Option<String>,
    pivot: Option<[f32; 3]>,
    #[serde(default)]
    pivot_mode: PivotMode,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SampleDrag {
    document: u64,
    session: String,
    offset: [f32; 3],
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EndDrag {
    document: u64,
    session: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DragStatus {
    document: u64,
}
fn gizmos(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    crate::transform_panel::register_inputs(ctx, bus)?;
    let api = ctx.try_service::<Gizmos>()?;
    let h = host.clone();
    bus.register(
        ctx,
        "transform_drag_begin",
        "开始拖动，约束名见 transform_drag_status。pivot_mode=selection_center 在按下时取选集中心，不传时按 pivot 或首项",
        move |p: BeginDrag| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let api = app.transforms.clone();
                    execute_transform(
                        app,
                        p.document,
                        &api,
                        Action::RemoteStart(
                            p.entities,
                            p.constraint.unwrap_or_else(|| "free".into()),
                            p.pivot,
                            p.pivot_mode,
                        ),
                    )
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(ctx,"transform_drag_status","列出已装载约束、当前拖动、会话与偏移",move|p:DragStatus|{let h=h.clone();let api=api.clone();async move{h.ask(move|app|{let m=app.active.as_ref().context("等待文档")?;ensure!(m.id==p.document,"文档已切换");Ok(Output::Json(json!({"document":m.id,"constraints":api.names(),"handles":api.handles().as_ref(),"drag":m._document.world.get_resource::<Gesture>()}))) }).await}})?;
    let h = host.clone();
    bus.register(
        ctx,
        "transform_drag_preview",
        "offset 为从按下起算的总量。平移用米，rotate_x/y/z 用对应轴角度，scale_x/y/z 用对应轴倍率，scale 用首项等比倍率",
        move |p: SampleDrag| {
            let h = h.clone();
            async move {
                h.ask(move |app| remote_sample(app, p.document, p.session, Some(p.offset), None))
                    .await
            }
        },
    )?;
    for (name, desc, commit) in [
        ("transform_drag_commit", "提交当前预览，合并一次撤销", true),
        ("transform_drag_cancel", "取消预览并恢复原位", false),
    ] {
        let h = host.clone();
        bus.register(ctx, name, desc, move |p: EndDrag| {
            let h = h.clone();
            async move {
                h.ask(move |app| remote_sample(app, p.document, p.session, None, Some(commit)))
                    .await
            }
        })?;
    }
    Ok(())
}
fn remote_sample(
    app: &mut App,
    doc: u64,
    session: String,
    offset: Option<[f32; 3]>,
    finish: Option<bool>,
) -> Result<Output> {
    let api = app.transforms.clone();
    execute_transform(
        app,
        doc,
        &api,
        Action::RemoteSample(session, offset, finish),
    )
}
fn transforms(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    use rayweft_view::transforms::Transforms;
    let h = host.clone();
    bus.register(
        ctx,
        "transform_list",
        "当前文档可编辑实体，每页 128 条，位移为父空间米制坐标",
        move |p: Page| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let model = app.active.as_mut().context("等待文档")?;
                    let offset = p.offset.unwrap_or(0);
                    if !rayweft_view::transforms::modifiers::Modifiers::active(
                        &model._document.world,
                    ) {
                        app.transforms
                            .navigation(&mut model._document.world, model.camera)?;
                    }
                    let mut nodes = app
                        .transforms
                        .transform_page(&mut model._document.world, offset);
                    let next = (nodes.len() > 128).then(|| offset + 128);
                    nodes.truncate(128);
                    Ok(Output::Json(
                        json!({"document":model.id,"nodes":nodes,"next":next}),
                    ))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "transform_selection_center",
        "只读：选中根节点的世界原点范围中点（米），返回的 pivot 可用于世界增量或拖动",
        move |p: Selection| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    ensure!(!app.loading, "等待场景就绪");
                    let model = app.active.as_ref().context("等待文档")?;
                    ensure!(model.id == p.document, "文档已切换");
                    let pivot = app
                        .transforms
                        .selection_center_handles(&model._document.world, &p.entities)?;
                    Ok(Output::Json(json!({"document": model.id, "pivot": pivot})))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    let api = ctx.try_service::<Transforms>()?;
    let edit = api.clone();
    bus.register(
        ctx,
        "transform_translate",
        "设置实体局部位置 [x,y,z] 米，保留旋转与缩放，一次撤销",
        move |p: MoveNode| {
            let h = h.clone();
            let edit = edit.clone();
            async move {
                h.ask(move |app| {
                    execute_transform(
                        app,
                        p.document,
                        &edit,
                        Action::Apply(
                            p.entity,
                            rayweft_view::transforms::PoseEdit {
                                position: Some(p.position),
                                rotate_deg: None,
                                scale_by: None,
                            },
                        ),
                    )
                })
                .await
            }
        },
    )?;
    let editor = api.clone();
    let bridge = host.clone();
    bus.register(
        ctx,
        "transform_pose",
        "单次提交：position 局部绝对米，rotate_deg 父轴 XYZ 依次增量度，scale_by 本地正倍率",
        move |p: PoseNode| {
            let h = bridge.clone();
            let editor = editor.clone();
            async move {
                h.ask(move |app| {
                    execute_transform(app, p.document, &editor, Action::Apply(p.entity, p.edit))
                })
                .await
            }
        },
    )?;
    let bridge = host.clone();
    let editor = api.clone();
    bus.register(
        ctx,
        "transform_world",
        "多选世界增量：edit 内填 translation 米、rotate_deg XYZ 度、scale_by 正倍率。顶层 pivot_mode=selection_center 取本次选集中心，省略时用 edit.pivot 或世界原点",
        move |p: WorldNodes| {
            let h = bridge.clone();
            let api = editor.clone();
            async move {
                h.ask(move |app| {
                    execute_transform(
                        app,
                        p.document,
                        &api,
                        Action::World(p.entities, p.edit, p.pivot_mode),
                    )
                })
                .await
            }
        },
    )?;
    let bridge = host.clone();
    let editor = api.clone();
    bus.register(
        ctx,
        "transform_reparent",
        "保持世界位姿重挂实体，parent 为父句柄或 root（移至根级）",
        move |p: ParentNode| {
            let h = bridge.clone();
            let api = editor.clone();
            async move {
                h.ask(move |app| {
                    execute_transform(
                        app,
                        p.document,
                        &api,
                        Action::Reparent(p.entity, (p.parent != "root").then_some(p.parent)),
                    )
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "transform_history",
        "撤销最近一次实体编辑或完整机位变更；redo=true 重做",
        move |p: Replay| {
            let h = h.clone();
            let api = api.clone();
            async move {
                h.ask(move |app| execute_transform(app, p.document, &api, Action::History(p.redo)))
                    .await
            }
        },
    )
}

pub(super) fn panel_tick(app: &mut App) {
    modifiers::tick(app);
    if let Some(model) = &mut app.active {
        let nav = app
            .transforms
            .navigation(&mut model._document.world, model.camera);
        if let Some(panel) = app.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.transform.set_handles(app.gizmos.handles());
            match nav {
                Ok(true) if panel.transform.open => panel.transform.refresh = true,
                Err(err) => panel.transform.error = Some(err.to_string()),
                _ => {}
            }
        }
    }
    sync_properties(app);
    sync_markers(app);
}

// 视口标记属于文档；即使没打开检查器，也要在预览或撤销改变全局矩阵后取新快照。
fn sync_markers(app: &mut App) {
    if let Some(model) = &mut app.active
        && let Some(view) = app.view.as_mut()
    {
        let world = &mut model._document.world;
        view.sync_selection(model.id, &app.trees, world, app.selection_scope.options());
        let Some(panel) = &mut view.panel else {
            return;
        };
        panel
            .transform
            .sync_markers(&app.gizmos, world, app.trees.selected(world));
        panel
            .transform
            .sync_corners(&app.trees, world, view.session.scene_version());
    }
}

/// 主窗和属性窗共用这一步。只提交输入、回读文档，不在工具窗推进动画时钟。
pub(super) fn sync_properties(app: &mut App) {
    let ready = !app.loading && app.view.as_ref().is_some_and(|v| v.shot.is_none());
    let Some(panel) = app.view.as_mut().and_then(|v| v.panel.as_mut()) else {
        return;
    };
    if panel.transform.deferred_cancel {
        if !ready {
            return;
        }
        panel.transform.deferred_cancel = false;
        panel.transform.pending = Some(Action::Drag([0.; 3], Some(false)));
    }
    // 属性窗的生命周期不能决定裁剪框在主视口中是否可操作。
    let clip_selected = app.active.as_ref().is_some_and(|m| {
        let w = &m._document.world;
        app.trees
            .selected(w)
            .is_some_and(|id| rayweft_view::transforms::clips::clip(w, id).is_some())
    });
    if !panel.transform.open && !clip_selected {
        panel.transform.clear_closed_clip();
        panel.transform.cancel_drag();
        if panel.transform.pending.is_none() {
            return;
        }
    }
    let Some(document) = app.active.as_ref().map(|m| m.id) else {
        return;
    };
    if let Some(action) = panel.transform.pending.take() {
        let dragging = matches!(action, Action::Drag(..));
        let cancelling = matches!(action, Action::Drag(_, Some(false)));
        let starting = matches!(
            action,
            Action::StartDrag(..) | Action::StartBoundary(_) | Action::StartCorner(_)
        );
        let api = app.transforms.clone();
        let result = execute_transform(app, document, &api, action);
        if let Some(panel) = app.view.as_mut().and_then(|v| v.panel.as_mut()) {
            if result.is_err() && (starting || dragging) {
                panel.transform.abort_input();
                // 宿主临时切换管线或正在出图时保留取消请求，等下一次可用的视口帧恢复。
                if dragging && (!ready || !cancelling) {
                    panel.transform.deferred_cancel = true;
                }
            }
            panel.transform.error = result.err().map(|err| err.to_string());
            app.windows.refresh("properties");
        }
    }
    let (Some(v), Some(model)) = (&mut app.view, &mut app.active) else {
        return;
    };
    let Some(panel) = &mut v.panel else {
        return;
    };
    let editor = &mut panel.transform;
    let w = &model._document.world;
    let selected = app.trees.selected(w);
    let details_changed =
        (editor.open || clip_selected) && editor.sync_modifiers(&app.modifiers, w, selected);
    editor.refresh |= clip_selected && !editor.showing_entity(selected);
    let reload = std::mem::take(&mut editor.refresh);
    if reload {
        editor.load(selected.and_then(|id| app.transforms.transform_row(w, id)));
    }
    let centered = editor.open && editor.refresh_center(&app.transforms, w);
    if reload || details_changed || centered {
        app.windows.refresh("properties");
    }
}
pub(super) fn execute_transform(
    app: &mut App,
    document: u64,
    api: &rayweft_view::transforms::Transforms,
    action: Action,
) -> Result<Output> {
    execute_edit(app, document, api, action, true)
}

/// 同窗写入复用窗口校验、渲染同步和撤销栈，记录来源，且不改变人的选区。
pub(crate) fn execute_collaboration(
    app: &mut App,
    document: u64,
    api: &rayweft_view::transforms::Transforms,
    action: Action,
) -> Result<Output> {
    use rayweft_view::transforms::Origin;
    let model = app.active.as_mut().context("等待文档")?;
    ensure!(!app.loading && model.id == document, "文档已切换");
    // 刷掉尚未记账的人工导航，再标记来源。不能把人刚刚旋转相机的历史记给 AI。
    api.navigation(&mut model._document.world, model.camera)?;
    api.set_origin(&mut model._document.world, Origin::Ai);
    let outcome = execute_edit(app, document, api, action, false);
    // 无效请求、渲染同步失败和空操作都可能没有入栈，不得污染下一次人工编辑。
    if let Some(model) = app.active.as_mut().filter(|m| m.id == document) {
        api.set_origin(&mut model._document.world, Origin::Human);
    }
    outcome
}

fn execute_edit(
    app: &mut App,
    document: u64,
    api: &rayweft_view::transforms::Transforms,
    action: Action,
    select_created: bool,
) -> Result<Output> {
    ensure!(!app.loading, "等待场景就绪");
    if let Action::Playback(control) = action {
        ensure!(
            app.active.as_ref().is_some_and(|m| m.id == document),
            "文档已切换"
        );
        let (updated, rebuilt) = modifiers::run(app, control)?;
        let playback = rayweft_view::transforms::modifiers::Modifiers::state(
            &app.active.as_ref().unwrap()._document.world,
        );
        if let Some(view) = &app.view {
            view.window.request_redraw();
        }
        return Ok(Output::Json(
            json!({"document":document,"updated":updated,"rebuilt":rebuilt,"playback":playback}),
        ));
    }
    let model = app.active.as_ref().context("等待文档")?;
    ensure!(model.id == document, "文档已切换");
    let view = app.view.as_ref().context("等待视口")?;
    ensure!(view.shot.is_none(), "请等待出图结束");
    let world = &model._document.world;
    // 没有预览和待提交导航时，直接在事务中解析一次目标即可。
    // 无效枢轴或过期选集不能打断正在播放的预览，合法请求则在恢复编辑基后取中心。
    let changing_base = || {
        rayweft_view::transforms::modifiers::Modifiers::active(world)
            || api.navigation_changed(world, model.camera)
    };
    let check_selection = |ids: &[String], point, mode: PivotMode| -> Result<()> {
        mode.validate(point)?;
        ensure!(!ids.is_empty(), "需要选择实体");
        api.resolve_selection(world, ids)?;
        Ok(())
    };
    match &action {
        Action::DeleteSelection(plan) => plan.validate(world)?,
        Action::World(ids, edit, mode) if changing_base() => {
            check_selection(ids, edit.pivot, *mode)?;
            edit.matrix()?;
        }
        Action::StartDrag(ids, _, point, mode) | Action::RemoteStart(ids, _, point, mode)
            if changing_base() =>
        {
            check_selection(ids, *point, *mode)?;
        }
        Action::StartCorner(start) => {
            let editor = &view.panel.as_ref().context("变换面板已关闭")?.transform;
            start.validate(editor, &app.trees, world, view.session.scene_version())?;
        }
        Action::Operation(op) if changing_base() => {
            op.validate(api, world)?;
        }
        _ => {}
    }
    stop_animation(app)?;
    let model = app.active.as_mut().context("等待文档")?;
    let view = app.view.as_mut().context("等待视口")?;
    let native = model.native.is_some();
    let mut sync = |source: &bevy_ecs::world::World, ids: &[bevy_ecs::entity::Entity]| {
        view.sync_nodes(source, ids, native)
    };
    let w = &mut model._document.world;
    if !matches!(action, Action::Drag(..) | Action::RemoteSample(..)) {
        api.navigation(w, model.camera)?;
    }
    let preview = matches!(
        action,
        Action::StartDrag(..)
            | Action::StartBoundary(_)
            | Action::StartCorner(_)
            | Action::Drag(_, None)
            | Action::RemoteSample(_, _, None)
    );
    // 导航由相机服务独立记录。只有真正提交的操作推进协作写入版本，
    // 拖动样本与取消不得让无关请求变成过期。
    let committed = !preview
        && !matches!(
            action,
            Action::Drag(_, Some(false)) | Action::RemoteSample(_, _, Some(false))
        );
    let mut created = None;
    let old_revision = app.trees.revision(w);
    let display_revision = rayweft_view::display::revision(w);
    // 只保留共享快照。显示切换可能只有掩码变化而没有动画、位姿或框的变化。
    let before = w
        .get_resource::<rayweft_view::clipping::Visibility>()
        .cloned();
    // 同一位姿的不同机位可以使用不同的独立框。比较共享名单，不扫描场景。
    let old_clips = w
        .get_resource::<rayweft_view::camera::ViewState>()
        .map(|v| v.current_clips().clone())
        .unwrap_or_default();
    let mut warning = None;
    // 插件操作和历史回放由实际发布的变更决定是否需要重载位姿。
    // 调灯和空操作都不能清掉尚未应用的旋转、缩放输入。
    let mut refresh_pose = !matches!(action, Action::Operation(_) | Action::History(_));
    let (updated, rebuilt) = match action {
        Action::Playback(_) => unreachable!(),
        Action::Camera(edit) => {
            // 与实体回放相同，末尾统一 pull_camera、失效旧画面并更新面板。
            api.edit_camera(w, edit)?;
            (0, false)
        }
        Action::Modifier(handle, edit) => {
            use crate::transform_panel::ModifierEdit;
            let id = api.resolve(w, &handle)?;
            match edit {
                ModifierEdit::Set { layer } => {
                    app.modifiers.configure(w, id, layer)?;
                    (0, false)
                }
                ModifierEdit::Remove { kind } => {
                    app.modifiers.remove(w, id, &kind)?;
                    (0, false)
                }
                ModifierEdit::Reset => app.modifiers.reset(w, id, &mut sync)?,
            }
        }
        Action::RemoteStart(ids, rule, pivot, mode) => {
            app.gizmos
                .begin_with_pivot(w, ids, rule, true, pivot, mode)?;
            let s = w.resource::<Gesture>();
            return Ok(Output::Json(
                json!({"document":document,"session":s.session,"constraint":s.constraint,"mode":s.mode,"pivot":s.pivot}),
            ));
        }
        Action::StartCorner(start) => {
            start.begin(&app.gizmos, &app.trees, w)?;
            (0, false)
        }
        Action::StartBoundary(start) => {
            app.gizmos.begin_boundary(w, start)?;
            (0, false)
        }
        Action::StartDrag(ids, rule, pivot, mode) => {
            app.gizmos
                .begin_with_pivot(w, ids, rule, false, pivot, mode)?;
            (0, false)
        }
        Action::Drag(d, end) => app.gizmos.sample(w, None, Some(d), end, &mut sync)?,
        Action::RemoteSample(session, d, end) => {
            app.gizmos.sample(w, Some(&session), d, end, &mut sync)?
        }
        Action::World(handles, edit, mode) => {
            let ids = api.resolve_selection(w, &handles)?;
            api.world_edit(w, &ids, edit, mode, &mut sync)?
        }
        Action::Apply(entity, edit) => api.edit_pose(w, &entity, edit, &mut sync)?,
        Action::Reparent(entity, parent) => {
            api.reparent_handles(w, &entity, parent.as_deref())?;
            (0, false)
        }
        Action::Group(name, parent) => {
            let parent = parent.map(|s| api.resolve(w, &s)).transpose()?;
            let id = api.group(w, parent, &name)?;
            if select_created {
                app.trees.select(w, id)?;
            }
            created = Some(id);
            (0, false)
        }
        Action::Rename(entity, name) => {
            let id = api.resolve(w, &entity)?;
            api.rename(w, id, &name)?;
            (0, false)
        }
        Action::Delete(_)
        | Action::DeleteSelection(_)
        | Action::History(_)
        | Action::Operation(_) => {
            use rayweft_view::transforms::SceneChange;
            let mut publish = |w: &mut bevy_ecs::world::World, change| {
                refresh_pose |= !matches!(
                    change,
                    SceneChange::Light(_)
                        | SceneChange::Clip(_)
                        | SceneChange::Drawing(_)
                        | SceneChange::Display
                );
                match change {
                    // 显示名称、共享关系也有历史；仅实际可见集合变化时清空累积。
                    SceneChange::Display => Ok((0, false)),
                    SceneChange::Drawing(_) => Ok((1, false)),
                    SceneChange::Renamed(_) => Ok((0, false)),
                    SceneChange::Clip(_) => {
                        app.windows.refresh("tree");
                        app.windows.refresh("photo");
                        Ok((1, false))
                    }
                    SceneChange::Light(id) => {
                        let (rebuilt, caution) = view.sync_light(w, id)?;
                        warning = caution;
                        Ok((1, rebuilt))
                    }
                    SceneChange::Branch(ids, present) => {
                        let status = view.sync_branch(w, &ids, present, native)?;
                        if !present && let Some(panel) = &mut view.panel {
                            for &id in ids.iter() {
                                panel.transform.forget(id);
                            }
                        }
                        app.windows.refresh("material");
                        Ok(status)
                    }
                    SceneChange::Poses(ids) if ids.is_empty() => Ok((0, false)),
                    SceneChange::Poses(ids) => view.sync_nodes(w, &ids, native),
                    SceneChange::Inserted(id) | SceneChange::Removed(id) => {
                        let present = matches!(change, SceneChange::Inserted(_));
                        let rebuilt = if w.get::<rayweft_view::light_rig::Photometry>(id).is_some()
                        {
                            let (rebuilt, caution) = view.sync_ies(w, id, present)?;
                            warning = caution;
                            rebuilt
                        } else {
                            view.sync_branch(w, &[id], present, native)?.1
                        };
                        if !present && let Some(panel) = &mut view.panel {
                            panel.transform.forget(id);
                        }
                        app.windows.refresh("tree");
                        app.windows.refresh("material");
                        Ok((1, rebuilt))
                    }
                }
            };
            match action {
                Action::Delete(entity) => {
                    let id = api.resolve(w, &entity)?;
                    api.delete_branch(w, id, publish)?
                }
                Action::DeleteSelection(plan) => api.commit_deletion(w, plan, publish)?,
                Action::History(redo) => api.replay_with(w, redo, publish)?,
                Action::Operation(operation) => {
                    let outcome = operation.execute(api, w, &mut publish)?;
                    created = outcome.created;
                    if select_created && let Some(id) = created {
                        app.trees.select(w, id)?;
                    }
                    outcome.update
                }
                _ => unreachable!(),
            }
        }
    };
    let camera_changed = api.pull_camera(w, &mut model.camera)?;
    let display_changed = rayweft_view::display::revision(w) != display_revision;
    let visual_change = before.as_ref() != w.get_resource::<rayweft_view::clipping::Visibility>();
    if !native && (visual_change || app.trees.revision(w) != old_revision) {
        view.reconcile_visibility(w, false);
    }
    if display_changed || visual_change {
        app.windows.refresh("tree");
        app.windows.refresh("photo");
        view.window.request_redraw();
    }
    let updated = updated.max(usize::from(visual_change));
    if !native && updated > 0 {
        use crate::window_group::InstanceTitle;
        let mode = if view.raster_only() {
            "光栅预览 · 单体模型未绑定节点，光追出图已停用"
        } else if view.enabled && view.trace.is_some() {
            "RT"
        } else {
            "Preview"
        };
        view.window
            .set_instance_title(&format!("{} · {mode}", model.title));
    }
    let clips_changed = w
        .get_resource::<rayweft_view::camera::ViewState>()
        .is_some_and(|v| &old_clips != v.current_clips());
    let updated = updated + usize::from(camera_changed || clips_changed);
    if clips_changed {
        app.windows.refresh("tree");
    }
    // 仅移动已记机位或其父组时，树结构与活动相机都可能没变。
    // 摄影面板在动作提交时重读实体位姿，不跟随每帧拖动预览。
    if (!preview && refresh_pose)
        || clips_changed
        || camera_changed
        || app.trees.revision(w) != old_revision
    {
        app.windows.refresh("photo");
    }
    // 光度节点的纯缩放可能只改变 ECS，仍需重置倍率草稿。
    if !preview && refresh_pose {
        app.windows.invalidate_bound_centers();
    }
    if !preview && let Some(panel) = &mut view.panel {
        if refresh_pose {
            panel.transform.invalidate_center();
        }
        if panel.transform.viewport_editing() {
            panel.transform.refresh |= refresh_pose;
            view.window.request_redraw();
        }
    }
    if updated > 0 {
        view.invalidate();
    }
    if let Some(panel) = &mut view.panel {
        panel.transform.warning = warning.clone();
    }
    if committed && app.collaboration_commands.is_some() {
        crate::collaboration::committed(w);
    }
    let mut result = json!({"document":document,"updated":updated,"rebuilt":rebuilt});
    if let Some(id) = created {
        result["entity"] = json!(id.to_bits().to_string());
    }
    if app.trees.revision(w) != old_revision || created.is_some() {
        view.window.request_redraw();
        app.sync_tree();
        // 删除与立即撤销可能落在同一轮消息中，必须在删除事务返回前解除绑定。
        app.sync_copies();
    }
    if let Some(msg) = warning {
        result["warning"] = json!(msg);
    }
    Ok(Output::Json(result))
}
fn capture(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    Binding::on(
        "保存视口截图",
        Scope::VIEW,
        Trigger::Press,
        [key(K::KeyS).with(crate::input::CTRL)],
        |a: &mut App, _| {
            ensure!(a.active.is_some() && !a.loading, "等待模型");
            a.capture = Some(a.file_origin());
            Ok(())
        },
    )
    .mount_local_only(
        ctx,
        bus,
        "frame_save",
        "本机选址与覆盖确认；获取 PNG 请用 viewer_screenshot",
    )?;
    use cordis_commands::Space;
    // 两个分支共享同一份工具契约，视口截图分支不会进入 UI 绘制。
    for include_ui in [false, true] {
        let h = host.clone();
        let args = Space::object([("ui", Space::literal(include_ui).expect("布尔字面量"))]);
        bus.split(
            ctx,
            "viewer_screenshot",
            "抓取应用内容 PNG；ui=true 合成界面，不读取桌面",
            args,
            move |p: Capture| {
                debug_assert_eq!(p.ui, include_ui);
                let h = h.clone();
                async move {
                    let image = h
                        .ask(move |app| {
                            if include_ui {
                                sync_markers(app);
                            }
                            let view = app.view.as_mut().context("等待窗口")?;
                            let model = app.active.as_ref().context("等待模型")?;
                            let camera = model.camera;
                            let world = &model._document.world;
                            if !include_ui {
                                return view.capture(&camera, world);
                            }
                            let inspector = app.windows.registered("material");
                            view.capture_frame(&camera, world, Some(inspector))
                        })
                        .await?;
                    tokio::task::spawn_blocking(move || {
                        let mut png = std::io::Cursor::new(Vec::new());
                        image.write_to(&mut png, image::ImageFormat::Png)?;
                        Ok(Output::Png(png.into_inner()))
                    })
                    .await?
                }
            },
        )?;
    }
    Ok(())
}
/// 按组合根已经取得的服务装配，不再由各命令重新解释环境变量。
/// 先装编辑器，再装可选检查器；逆序释放时关闭界面不会撤回编辑命令。
async fn install_materials(
    ctx: &Context,
    bus: &Arc<Commands>,
    host: &Main,
    services: &crate::MaterialServices,
) -> Result<Vec<FiberHandle>> {
    if services.bridge.is_none() {
        return Ok(Vec::new());
    }
    let mut handles = vec![
        ctx.spawn(PreparedPlugin::from_input(
            Provider(material::register),
            (bus.clone(), host.clone()),
        ))
        .await?,
    ];
    if services.panel.is_some() {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(inspector::register),
                (bus.clone(), host.clone()),
            ))
            .await?,
        );
    }
    Ok(handles)
}

#[cfg(test)]
#[path = "../tests/unit/automation/material.rs"]
mod material_tests;

#[cfg(test)]
#[path = "../tests/unit/automation/exports.rs"]
mod export_tests;

pub(super) async fn install(
    ctx: &Context,
    proxy: EventLoopProxy<Message>,
    stdio: bool,
    collaboration: Option<(&Arc<Commands>, &crate::collaboration::Session)>,
    materials: &crate::MaterialServices,
) -> Result<Vec<FiberHandle>> {
    let mut handles = vec![
        ctx.spawn(PreparedPlugin::from_input(CommandPlugin, ()))
            .await?,
    ];
    let bus = ctx.try_service::<Commands>()?;
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            rayweft_view::light_rig::PhotometryPlugin,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            crate::panel_host::HostPlugin,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(crate::panel_host::Builtins, ()))
            .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(crate::gizmos::GizmoPlugin, ()))
            .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            crate::gizmos::TranslationHandles,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(crate::gizmos::AffineHandles, ()))
            .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            crate::transform_panel::clip_markers::ClipMarkers,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            crate::transform_panel::lamp_markers::LampMarkers,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            rayweft_view::animation::Oscillation,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            rayweft_view::hierarchy::TreePlugin,
            (),
        ))
        .await?,
    );
    handles.push(
        ctx.spawn(PreparedPlugin::from_input(
            rayweft_view::picking::PickingPlugin,
            (),
        ))
        .await?,
    );
    let events = proxy.clone();
    let main = Main(Arc::new(move |dispatch| {
        events
            .send_event(Message::Execute(dispatch))
            .map_err(|_| anyhow::anyhow!("窗口已关闭"))
    }));
    if let Some((commands, session)) = collaboration {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(collab::register),
                (commands.clone(), (main.clone(), session.clone())),
            ))
            .await?,
        );
    }
    let providers = [
        scene as fn(&Context, &Arc<Commands>, &Main) -> Result<()>,
        sky::register,
        hierarchy,
        modifiers::register,
        import_model,
        windows,
        ies,
        pick_node,
        crate::selection_scope::register,
        transforms,
        gizmos,
        camera::register,
        navigation::register,
        capture,
    ];
    for register in providers {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(register),
                (bus.clone(), main.clone()),
            ))
            .await?,
        );
    }
    for register in VIEWPORT_MENUS {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(register.0),
                (bus.clone(), ()),
            ))
            .await?,
        );
    }
    let documents = documents::Documents::new(main.clone());
    for register in [
        lights::register::<documents::Documents>
            as fn(&Context, &Arc<Commands>, &documents::Documents) -> Result<()>,
        clips::register,
    ] {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                Provider(register),
                (bus.clone(), documents.clone()),
            ))
            .await?,
        );
    }
    handles.extend(install_materials(ctx, &bus, &main, materials).await?);
    if stdio {
        handles.push(
            ctx.spawn(PreparedPlugin::from_input(
                cordis_mcp::Stdio,
                cordis_mcp::Options {
                    commands: bus,
                    disconnected: Arc::new(move || {
                        let _ = proxy.send_event(Message::Disconnect);
                    }),
                },
            ))
            .await?,
        );
    }
    Ok(handles)
}
