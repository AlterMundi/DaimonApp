use super::*;

/// Each call reads the files as they are then, whole; one that is no text or
/// too long is a path and its size, and a missing one is said.
#[test]
fn the_files_are_read_at_each_use() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let put = |name: &str, text: &str| {
        std::fs::write(dir.path().join(name), text).unwrap_or_else(|e| panic!("{e}"));
    };
    let files: Files = serde_json::from_value(serde_json::json!({
        "files": ["ROLE.md"], "resume": ["PLAN.md", "gone.md", "."]
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let workspace = dir.path().display().to_string();
    put("ROLE.md", "integrate");
    put("PLAN.md", "step one");
    let first = files.now(&workspace);
    assert_eq!(first[0].text.as_deref(), Some("integrate"));
    assert!(first[0].directs && !first[1].directs);
    assert_eq!(
        (first[1].bytes, first[1].text.as_deref()),
        (8, Some("step one"))
    );
    assert!(first[2].gap.is_some() && first[3].gap.is_some());
    put("ROLE.md", &"r".repeat(14_268));
    put("PLAN.md", "step two");
    let then = files.now(&workspace);
    let text = then[0].text.as_ref();
    assert_eq!(
        (then[0].bytes, text.map(String::len)),
        (14_268, Some(14_268))
    );
    assert_eq!(
        then[1].sha256,
        Some(daimon_core::files::digest(b"step two"))
    );
    assert_ne!(then[1].sha256, first[1].sha256);
    std::fs::write(dir.path().join("ROLE.md"), [0xff, 0xfe]).unwrap_or_else(|e| panic!("{e}"));
    put("PLAN.md", &"p".repeat(4 * 1024 * 1024 + 1));
    let last = files.now(&workspace);
    assert!(last[0].text.is_none() && last[0].sha256.is_some() && last[0].gap.is_none());
    assert_eq!(
        (last[1].bytes, &last[1].text, &last[1].sha256),
        (4 * 1024 * 1024 + 1, &None, &None)
    );
}
