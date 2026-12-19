use super::*;
use winit::event::{ElementState, MouseButton};
const AX: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

fn frame() -> Frame {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::splat(3.), Vec3::ZERO)
        .unwrap();
    Frame {
        cam,
        center: egui::pos2(500., 500.),
        f: 500. / (cam.vertical_fov().to_radians() * 0.5).tan(),
        origin: Vec3::ZERO,
    }
}
#[test]
fn ring_and_scale_follow_projected_geometry() {
    let f = frame();
    let r = f.cam.distance() * 92. / f.f;
    for (i, n) in AX.into_iter().enumerate() {
        let a = AX[(i + 1) % 3] * r;
        let b = n.cross(a);
        let ring = HandleSpec::new("r", Handle::Ring(n.into()), [255; 3], 92.);
        let p = f.project(a).unwrap();
        let q = f.project(b).unwrap();
        assert_eq!(
            f.layout(std::slice::from_ref(&ring), None, Some(p), None),
            Some(0)
        );
        let start = f.point(ring.shape, p).unwrap();
        assert!(
            f.sample(&ring, start, q)
                .unwrap()
                .abs_diff_eq(n * 90., 0.002)
        );
        let bar = HandleSpec::new("s", Handle::Scale(n.into()), [255; 3], 92.);
        let p = f.project(n * r).unwrap();
        assert_eq!(
            f.layout(std::slice::from_ref(&bar), None, Some(p), None),
            Some(0)
        );
        let start = f.point(bar.shape, p).unwrap();
        assert!(
            f.sample(&bar, start, f.project(n * r * 2.).unwrap())
                .unwrap()
                .abs_diff_eq(Vec3::ONE + n, 0.002)
        );
    }
}
#[test]
fn perspective_hit_and_constraint() {
    let f = frame();
    let specs = rayweft_view::gizmos::TranslationHandles::specs().map(|p| p.0);
    let length = f.cam.distance() * 92. / f.f;
    for i in 0..3 {
        let a = AX[i];
        let b = AX[(i + 1) % 3];
        let c = AX[(i + 2) % 3];
        for (h, pos, delta) in [
            (Handle::Arrow(a.into()), a * 0.78, a * 0.4),
            (
                Handle::Plane {
                    u: b.into(),
                    v: c.into(),
                },
                (b + c) * 0.35,
                b * 0.13 - c * 0.07,
            ),
        ] {
            let p = f.project(pos * length).unwrap();
            let q = f.project(pos * length + delta).unwrap();
            assert_eq!(
                f.layout(&specs, None, Some(p), None)
                    .map(|i| specs[i].shape),
                Some(h)
            );
            let d = f.point(h, q).unwrap() - f.point(h, p).unwrap();
            assert!(d.abs_diff_eq(delta, 1e-4), "{h:?} {d:?}");
        }
    }
    assert_eq!(f.layout(&specs, None, Some(f.center), None), Some(6));
    assert_eq!(f.layout(&specs, None, Some(Pos2::ZERO), None), None);
    let mut back = f;
    back.origin = 2. * f.cam.eye();
    assert!(back.layout(&specs, None, Some(f.center), None).is_none());
    let diag = Vec3::new(1., -1., 0.).normalize();
    let extra = [HandleSpec::new(
        "diag",
        Handle::Arrow(diag.into()),
        [180, 90, 20],
        110.,
    )];
    let p = f.project(diag * length).unwrap();
    assert_eq!(f.layout(&extra, None, Some(p), None), Some(0));
    assert_eq!(f.layout(&[], None, Some(p), None), None);
}
#[test]
fn viewport_gesture() {
    let f = frame();
    let mut e = Editor {
        open: true,
        ..Default::default()
    };
    e.set_handles(
        rayweft_view::gizmos::TranslationHandles::specs()
            .map(|p| p.0)
            .into(),
    );
    e.load(Some(super::super::TransformRow {
        entity: "5".into(),
        kind: "mesh",
        name: None,
        parent: None,
        local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
        position: [0.; 3],
        world_position: [0.; 3],
    }));
    let ctx = egui::Context::default();
    let paint = |e: &mut Editor| {
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.))),
                ..Default::default()
            },
            |ui| e.overlay(ui.ctx(), Some((f.cam, [1000, 1000]))),
        );
    };
    paint(&mut e);
    let device_id = winit::event::DeviceId::dummy();
    let button = |state| E::MouseInput {
        device_id,
        state,
        button: MouseButton::Left,
    };
    let cursor = |p: Pos2| E::CursorMoved {
        device_id,
        position: winit::dpi::PhysicalPosition::new(p.x as f64, p.y as f64),
    };
    assert!(!e.handle_event(&ctx, &cursor(Pos2::ZERO), true, Gesture::None));
    assert!(!e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    e.handle_event(&ctx, &cursor(f.center), true, Gesture::None);
    assert!(e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    assert!(matches!(e.pending.take(), Some(Action::StartDrag(..))));
    let delta = f.cam.rotation() * Vec3::X * 0.3;
    assert!(e.handle_event(
        &ctx,
        &cursor(f.project(delta).unwrap()),
        true,
        Gesture::None
    ));
    paint(&mut e);
    assert!(
        matches!(e.pending.take(),Some(Action::Drag(d,None)) if Vec3::from(d).abs_diff_eq(delta,1e-4))
    );
    assert!(e.handle_event(&ctx, &E::Focused(false), true, Gesture::None));
    assert!(matches!(
        e.pending.take(),
        Some(Action::Drag(_, Some(false)))
    ));
    paint(&mut e);
    e.handle_event(&ctx, &cursor(f.center), true, Gesture::None);
    assert!(e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    e.pending.take();
    assert!(e.handle_event(
        &ctx,
        &button(ElementState::Released),
        true,
        Gesture::Release
    ));
    paint(&mut e);
    assert!(matches!(
        e.pending.take(),
        Some(Action::Drag(_, Some(true)))
    ));
    assert!(e.gizmo.grab.is_none());
}
