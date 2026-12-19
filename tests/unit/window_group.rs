use super::*;
#[test]
fn instance_titles_share_owner() {
    let prefix = format!("[光纬 #{}] ", instance());
    for title in ["视口", "实体树", "材质"] {
        assert!(attributes(title).title.starts_with(&prefix));
    }
}
