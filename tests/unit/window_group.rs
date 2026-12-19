use super::*;
#[test]
fn instance_titles_share_owner() {
    let prefix = format!("[光纬 #{}] ", instance());
    for title in ["视口", "实体树", "材质"] {
        assert!(attributes(title).title.starts_with(&prefix));
    }
}

#[test]
fn opening_tools_does_not_take_viewport_focus() {
    let tool = tool_attributes("材质调节");
    assert!(!tool.active);
    assert!(tool.visible);
    assert_eq!(tool.title, attributes("材质调节").title);
}
