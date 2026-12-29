//! 裁剪设施是编辑器标记，不是可见性快照的一部分。停用或未被机位采用仍可编辑。
use bevy_ecs::world::World;
use cordis::{Context, Plugin};
use rayweft_view::{
    gizmos::{
        Gizmos,
        markers::{BoxMarker, MarkerView, Markers},
    },
    transforms::clips,
};

pub(crate) struct ClipMarkers;
impl Plugin for ClipMarkers {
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
            .register_markers(&ctx, "clip_volumes", collect)
            .map_err(std::io::Error::other)
    }
}

pub(super) fn collect(world: &World, view: &MarkerView, out: &mut Markers) {
    // 隐藏只藏图标，不禁用框，也不改变框的裁剪与机位引用。
    let hidden = world
        .get_resource::<rayweft_view::clipping::Visibility>()
        .map(|v| v.hidden_ids());
    clips::visit(world, |entity, transform, clip, in_view| {
        if hidden.is_some_and(|ids| ids.contains(&entity)) {
            return;
        }
        let selected = view.editing == Some(entity);
        let rgb = match (clip.enabled, in_view, selected) {
            (false, _, _) => [159, 166, 179],
            (_, false, _) => [178, 146, 232],
            (_, _, true) => [255, 181, 55],
            _ => [66, 218, 236],
        };
        out.boxes.push(BoxMarker {
            entity,
            transform,
            shape: clip.shape,
            selected,
            rgb,
        });
    });
}
