//! 同一份方管、薄板和两个同名框，供窗口输入和独立进程出图回归共用。
use anyhow::Result;
use bevy_ecs::world::World;
use glam::{Mat4, Vec3};
use rayweft_view::{
    archive::{Contents, Export},
    camera::{ClipSet, Orbit, Views},
    clipping::{ClipVolume, Filter},
    scene::{Geometry, Node, Primitive},
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use std::path::Path;

pub(super) const LABEL: &str = "方管 <A> & B";

fn quad(a: [f32; 2], b: [f32; 2]) -> Primitive {
    let ([x, y], [u, v]) = (a, b);
    Primitive {
        positions: vec![[x, y, -1.], [u, v, -1.], [u, v, 1.], [x, y, 1.]],
        indices: vec![0, 1, 2, 0, 2, 3],
        uv: vec![],
        image: None,
        color: [1.; 4],
        normals: vec![],
        material: Some(0),
    }
}

pub(super) fn fixture(path: &Path) -> Result<()> {
    let mut w = World::new();
    let mut add = |parts: Vec<Primitive>, name: &str| -> Result<()> {
        let pose = Mat4::IDENTITY;
        let id = w
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: pose,
                    global: pose,
                },
                Geometry(parts.into()),
            ))
            .id();
        Transforms.rename(&mut w, id, name)
    };
    let mut tube = vec![];
    for r in [2., 1.] {
        let corners = [[-r, -r], [r, -r], [r, r], [-r, r]];
        for i in 0..4 {
            tube.push(quad(corners[i], corners[(i + 1) % 4]));
        }
    }
    add(tube, LABEL)?;
    add(vec![quad([-2., 3.], [2., 3.])], "薄板")?;
    let camera = Orbit::fit(-Vec3::splat(4.), Vec3::splat(4.), 1.);
    Transforms.attach_camera(&mut w, camera);
    for height in [0., 3.] {
        let config = Clip {
            enabled: true,
            filter: Filter::default().into(),
            shape: ClipVolume::new([None, None, Some(height)], [None; 3])?,
        };
        let (id, ()) =
            Transforms.create_clip(&mut w, "同名", Mat4::IDENTITY, config, |_, _| Ok(()))?;
        let set = ClipSet::only(&w, vec![id])?;
        Transforms.edit_camera(&mut w, CameraEdit::Clips(set))?;
        w.resource_mut::<Views>().remember(camera, 1.)?;
    }
    Export::capture(
        &mut w,
        Contents {
            enabled: true,
            items: vec![(0, "白色".into(), Default::default())],
        },
        true,
    )?
    .save(path)
}
