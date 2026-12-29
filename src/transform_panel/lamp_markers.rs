//! 灯具只贡献几何数据，不自己处理镜头、命中、标签层级或鼠标事件。
use bevy_ecs::prelude::{Entity, World};
use cordis::{Context, Plugin};
use glam::{Mat4, Vec3};
use rayweft_view::{
    gizmos::{
        Gizmos,
        markers::{Icon, MarkerView, Markers, Wireframe},
    },
    light_rig::Distribution,
    scene::Node,
    trace::light_frame,
    transforms::lights::{Kind, Lamp, Values},
};
use std::sync::{Arc, LazyLock};

pub(super) const KEY: &str = "lights";
pub(crate) struct LampMarkers;
impl Plugin for LampMarkers {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        ctx.try_service::<Gizmos>()
            .map_err(std::io::Error::other)?
            .register_markers(&ctx, KEY, collect)
            .map_err(std::io::Error::other)
    }
}

// 灯罩、灯丝和螺口。路径只存一份，不依赖当前字体是否有灯泡字符。
const BULB: &[&[[f32; 2]]] = &[
    &[
        [-3., 4.],
        [-4., 1.],
        [-6., -1.],
        [-6.5, -4.],
        [-5.5, -7.],
        [-3., -9.],
        [0., -9.5],
        [3., -9.],
        [5.5, -7.],
        [6.5, -4.],
        [6., -1.],
        [4., 1.],
        [3., 4.],
        [-3., 4.],
    ],
    &[[-2.5, -3.], [0., -1.], [2.5, -3.]],
    &[[0., -1.], [0., 4.]],
    &[[-3., 6.5], [3., 6.5]],
    &[[-1.5, 9.], [1.5, 9.]],
];
const RING: &[&[[f32; 2]]] = &[&[
    [8., 0.],
    [7.4, 3.1],
    [5.7, 5.7],
    [3.1, 7.4],
    [0., 8.],
    [-3.1, 7.4],
    [-5.7, 5.7],
    [-7.4, 3.1],
    [-8., 0.],
    [-7.4, -3.1],
    [-5.7, -5.7],
    [-3.1, -7.4],
    [0., -8.],
    [3.1, -7.4],
    [5.7, -5.7],
    [7.4, -3.1],
    [8., 0.],
]];

fn tint(values: Values) -> [u8; 3] {
    if !values.enabled || values.intensity == 0. {
        return [128; 3];
    }
    let rgb = values.emission_color();
    let peak = rgb.into_iter().fold(0.001, f32::max);
    let [r, g, b] = rgb.map(|c| 0.09 + 0.91 * c / peak);
    let color: egui::Color32 = egui::Rgba::from_rgb(r, g, b).into();
    [color.r(), color.g(), color.b()]
}

// 归一化峰值对应半米的图示半径，不代表光源半径、范围或照度阈值。
const WEB_RADIUS_M: f32 = 0.5;
static AXIS: LazyLock<Arc<[Vec<Vec3>]>> =
    LazyLock::new(|| Arc::from([vec![Vec3::ZERO, Vec3::NEG_Z]]));

pub(super) fn collect(world: &World, view: &MarkerView, out: &mut Markers) {
    // 没有灯的文档不需要注册组件。默认过滤 Disabled，撤销或删除移除 Node 后也不会残留。
    let Some(mut lamps) = world.try_query::<(Entity, &Node, &Lamp)>() else {
        return;
    };
    // 隐藏灯具只隐藏图标与配光示意；本体强度、启用值由其它模块保持原样。
    let hidden = world
        .get_resource::<rayweft_view::clipping::Visibility>()
        .map(|v| v.hidden_ids());
    for (entity, node, lamp) in lamps.iter(world) {
        if hidden.is_some_and(|ids| ids.contains(&entity)) {
            continue;
        }
        let editing = view.editing == Some(entity);
        let ies = lamp.kind() == Kind::Photometric;
        if !editing && !ies {
            continue;
        }
        let rgb = tint(lamp.values());
        out.icons.push(Icon {
            entity,
            anchor: node.global.w_axis.truncate(),
            paths: if editing { RING } else { BULB },
            rgb,
            hit_radius: if editing { 0. } else { 11. },
        });
        if !editing || !ies || !view.details(KEY) {
            continue;
        }
        let Some(web) = world
            .get::<Distribution>(entity)
            .filter(|d| !d.curves.is_empty())
        else {
            continue;
        };
        // 与光追共用刚性光轴，父级平移和旋转跟随，非均匀缩放不会扭曲配光角。
        let Ok(pose) = light_frame(node.global) else {
            continue;
        };
        let transform = pose * Mat4::from_scale(Vec3::splat(WEB_RADIUS_M));
        out.wires.push(Wireframe {
            transform,
            paths: web.curves.clone(),
            rgba: [139, 215, 244, 176],
            width: 0.9,
        });
        let [r, g, b] = rgb;
        out.wires.push(Wireframe {
            transform,
            paths: AXIS.clone(),
            rgba: [r, g, b, 255],
            width: 1.4,
        });
    }
}
