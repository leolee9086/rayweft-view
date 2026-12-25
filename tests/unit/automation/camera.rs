use super::*;
use rayweft_view::{
    camera::Views,
    clipping::ClipVolume,
    transforms::{Transforms, active_camera, clips::Clip},
};

#[test]
fn bookmark_commands_freeze_handles_and_distinguish_an_empty_list() -> Result<()> {
    let mut w = bevy_ecs::world::World::new();
    let camera = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    Transforms.attach_camera(&mut w, camera);
    let config = Clip {
        shape: ClipVolume::new([None; 3], [Some(0.), None, None])?,
        filter: Default::default(),
        enabled: true,
    };
    let (id, ()) =
        Transforms.create_clip(&mut w, "切墙", glam::Mat4::IDENTITY, config, |_, _| Ok(()))?;
    let handle = id.to_bits().to_string();
    let request: Bookmarks = serde_json::from_value(json!({
        "document": 7, "action": "set_clips", "clips": [handle, handle],
    }))?;
    assert!(matches!(request.action, Operation::SetClips));
    let edit = Bookmarks::change_clips(&Transforms, &w, request.clips.unwrap())?;
    Transforms.edit_camera(&mut w, edit)?;
    rayweft_view::camera::ViewEdit::new(&mut w).remember(camera, 1.)?;
    let bad = active_camera(&w).unwrap().to_bits().to_string();
    assert!(Bookmarks::change_clips(&Transforms, &w, vec![handle.clone(), bad]).is_err());
    let empty = Bookmarks::change_clips(&Transforms, &w, vec![])?;
    Transforms.edit_camera(&mut w, empty)?;
    let report = |world: &bevy_ecs::world::World| -> Result<_> {
        let Output::Json(row) = Bookmarks::report(request.document, Views::read(world))? else {
            anyhow::bail!("需要机位回执")
        };
        Ok(row)
    };
    let row = report(&w)?;
    assert_eq!(row["document"], 7);
    assert_eq!(row["clips"], json!([]));
    assert_eq!(row["shots"][0]["clips"], json!([handle]));
    Transforms.undo(&mut w)?;
    assert_eq!(report(&w)?["clips"], json!([handle]));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(report(&w)?["shots"], json!([]));
    Transforms.undo(&mut w)?;
    assert!(report(&w)?["clips"].is_null());
    Ok(())
}
