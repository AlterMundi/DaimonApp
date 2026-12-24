use super::*;

/// Each call reads the files as they are then; a short one
/// goes whole and a long one is a path and a digest, and a missing one is said.
#[test]
fn the_files_are_read_at_each_use() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let put = |name: &str, text: &str| {
        std::fs::write(dir.path().join(name), text).unwrap_or_else(|e| panic!("{e}"));
    };
    let files: Files = serde_json::from_value(serde_json::json!({
        "role": "ROLE.md", "resume": ["PLAN.md", "gone.md", "."]
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let workspace = dir.path().display().to_string();
    put("ROLE.md", "integrate");
    put("PLAN.md", "step one");
    let first = files.now(&workspace);
    assert_eq!(first[0].text.as_deref(), Some("integrate"));
    assert!(first[0].role && !first[1].role);
    assert_eq!(
        (first[1].bytes, first[1].text.as_deref()),
        (8, Some("step one"))
    );
    assert!(first[2].gap.is_some() && first[3].gap.is_some());
    put("ROLE.md", &"r".repeat(4_000));
    put("PLAN.md", "step two");
    let then = files.now(&workspace);
    assert_eq!((then[0].bytes, &then[0].text), (4_000, &None));
    assert_eq!(
        then[1].sha256,
        Some(daimon_core::files::digest(b"step two"))
    );
    assert_ne!(then[1].sha256, first[1].sha256);
}
