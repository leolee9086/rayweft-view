use super::publish_light;
use anyhow::Result;
use bevy_ecs::world::World;

#[test]
fn active_and_parked_lights_report_rebind_separately() -> Result<()> {
    let mut w = World::new();
    let mut count = 0;
    let commit = |calls: &mut usize, _: &World| {
        *calls += 1;
        Ok(false)
    };
    let skip = |_: &mut World, _: &mut usize| panic!("未重建不能重绑");
    assert_eq!(
        publish_light(None, None, &mut w, commit, skip)?,
        (false, None)
    );
    assert_eq!(
        publish_light(None, Some(&mut count), &mut w, commit, skip)?,
        (false, None)
    );
    assert_eq!(count, 1);
    let (rebuilt, warning) = publish_light(
        Some(&mut count),
        None,
        &mut w,
        |calls, _| {
            *calls += 1;
            Ok(true)
        },
        |_, _| anyhow::bail!("表面绑定已失效"),
    )?;
    assert_eq!(count, 2);
    assert!(rebuilt && warning.unwrap().contains("表面绑定已失效"));
    let failed = publish_light(
        None,
        Some(&mut count),
        &mut w,
        |_, _| anyhow::bail!("提交失败"),
        skip,
    );
    assert_eq!(failed.unwrap_err().to_string(), "提交失败");
    Ok(())
}
