use super::*;
use bevy_ecs::{entity_disabling::Disabled, world::World};
use glam::Mat4;
use rayweft_view::{
    gizmos::{HandleSpec, Shape3 as Handle},
    scene::Node,
    transforms::Transforms,
};

#[test]
fn wire_interrupted_by_eye_plane_does_not_join_across_camera() {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::Z, Vec3::ZERO)
        .unwrap();
    let frame = Frame::new(cam, [640, 480], 1., Vec3::ZERO);
    let path = [-Vec3::X, Vec3::ZERO, 2. * Vec3::Z, Vec3::Y, Vec3::X];
    let mut runs = Vec::new();
    visible_runs(path.into_iter().map(|p| frame.project(p)), |p| runs.push(p));
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].last(), Some(&frame.center));
    assert_eq!(runs[1].first().copied(), frame.project(Vec3::Y));
    assert!(frame.project(cam.eye()).is_none());
}

#[test]
fn markers_share_projection_and_pick_order_but_not_other_documents_or_handles() {
    let mut w = World::new();
    let mut editor = Editor::default();
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::Z * 2., Vec3::ZERO)
        .unwrap();
    let size = [800, 600];
    let center = [400., 300.];
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(2.);
    let paint = |editor: &mut Editor, view| {
        let _ = crate::ui_frame::run(&ctx, Default::default(), |ui| {
            editor.overlay(ui.ctx(), view)
        });
    };
    let layer = &mut editor.gizmo.markers;
    layer.world = Some(w.id());
    // 测试用十字形图标：近处、背后、远处，故意不按深度提交。
    let [near, _, far] = [1., 3., 0.].map(|z| {
        let anchor = Vec3::Z * z;
        let m = Mat4::from_translation(anchor);
        let entity = w
            .spawn(Node {
                parent: None,
                local: m,
                global: m,
                source_index: 0,
            })
            .id();
        layer.batch.icons.push(Icon {
            entity,
            anchor,
            rgb: [255; 3],
            hit_radius: 10.,
            paths: &[&[[-4., 0.], [4., 0.]], &[[0., -4.], [0., 4.]]],
        });
        entity
    });
    let hit = |e: &Editor, world: &World, p| e.marker_at(world, cam, size, p);
    assert_eq!(hit(&editor, &w, center), None);
    paint(&mut editor, Some((cam, size)));
    assert_eq!(editor.gizmo.markers.visible.len(), 2);
    assert_eq!(hit(&editor, &w, center), Some(near));
    assert_eq!(hit(&editor, &w, [418., 300.]), Some(near));
    assert_eq!(hit(&editor, &w, [422., 300.]), None);
    assert_eq!(hit(&editor, &World::new(), center), None);
    assert_eq!(editor.marker_at(&w, cam, [802, 600], center), None);
    assert_eq!(
        editor.marker_at(&w, cam.with_vertical_fov(60.).unwrap(), size, center),
        None
    );
    w.entity_mut(near).insert(Disabled);
    assert_eq!(hit(&editor, &w, center), Some(far));
    editor.focus_entity(Transforms.transform_row(&w, far));
    editor.set_handles(std::sync::Arc::from([HandleSpec::new(
        "free",
        Handle::Center,
        [255; 3],
        7.,
    )]));
    paint(&mut editor, Some((cam, size)));
    assert_eq!(hit(&editor, &w, center), None);
    editor.open = false;
    paint(&mut editor, None);
    assert_eq!(hit(&editor, &w, center), None);
}
