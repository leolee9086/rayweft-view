use super::*;
use anyhow::anyhow;

#[test]
fn preview_is_centered_in_a_stable_square_slot() {
    let slot = egui::Rect::from_min_size(egui::pos2(8., 16.), egui::Vec2::splat(66.));
    for (source, expected) in [
        ([132., 66.], [66., 33.]),
        ([66., 132.], [33., 66.]),
        ([132., 132.], [66., 66.]),
    ] {
        let rect = preview_rect(slot, source.into());
        assert_eq!(rect.center(), slot.center());
        assert_eq!(rect.size(), expected.into());
    }
}

#[test]
fn directory_and_apply_requests_are_independent() {
    let mut browser = Browser::default();
    browser.list(false);
    browser.apply("studio", "2k");
    browser.apply("another", "1k");

    let requests = browser.take_requests();
    assert_eq!(requests.len(), 2);
    assert!(matches!(&requests[0], Request::List { refresh: false, .. }));
    assert!(matches!(
        &requests[1],
        Request::Apply { name, resolution, .. } if name == "studio" && resolution == "2k"
    ));
    assert!(browser.take_requests().is_empty());

    let apply_id = requests[1].id();
    browser.reply(None, apply_id, Ok(Reply::Applied));
    assert_eq!(browser.status, "天球已缓存");
    assert_eq!(browser.list_request, Some(requests[0].id()));
}

#[test]
fn thumbnail_requests_are_bounded_and_do_not_block_apply() {
    let mut browser = Browser::default();
    let first = Entry::new("first", "first", "first", None);
    let second = Entry::new("second", "second", "second", None);

    browser.thumbnail(&first);
    browser.thumbnail(&second);
    browser.apply("first", "4k");

    let requests = browser.take_requests();
    assert_eq!(requests.len(), 2);
    assert!(matches!(&requests[0], Request::Thumb { .. }));
    assert!(matches!(&requests[1], Request::Apply { .. }));

    let first_id = requests[0].id();
    browser.reply(None, first_id, Err(anyhow!("预览暂不可用")));
    assert!(browser.failed.contains("first"));

    browser.thumbnail(&second);
    let requests = browser.take_requests();
    assert_eq!(requests.len(), 1);
    assert!(matches!(
        &requests[0],
        Request::Thumb { entry, .. } if entry.id == "second"
    ));
}

#[test]
fn stale_thumbnail_reply_does_not_finish_current_request() {
    let mut browser = Browser::default();
    browser.thumbnail(&Entry::new("old", "old", "old", None));
    let old = browser.take_requests().pop().unwrap();
    let old_id = old.id();
    browser.thumbnail_request = None;
    browser.thumbnail(&Entry::new("current", "current", "current", None));
    let current_id = browser.thumbnail_request.as_ref().unwrap().0;

    browser.reply(None, old_id, Err(anyhow!("旧预览失败")));

    assert_eq!(browser.thumbnail_request.as_ref().unwrap().0, current_id);
    assert!(!browser.failed.contains("current"));
}

#[test]
fn failed_directory_can_retry_without_clearing_apply_state() {
    let mut browser = Browser::default();
    browser.list(false);
    let first = browser.take_requests().pop().unwrap();
    browser.apply("studio", "1k");
    let apply = browser.take_requests().pop().unwrap();

    browser.reply(None, first.id(), Err(anyhow!("网络不可用")));
    assert!(browser.list_failed);
    assert_eq!(browser.apply_request, Some(apply.id()));
    browser.list(true);

    let retry = browser.take_requests().pop().unwrap();
    assert!(matches!(retry, Request::List { refresh: true, .. }));
}
