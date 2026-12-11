//! The committed JSON Schema of the adapter contract matches the Rust types
//! (§7.3). Regenerate with `UPDATE_SCHEMA=1 cargo test -p daimon-core --test schema`.

#[test]
fn committed_schema_is_current() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/adapter-contract.json");
    let current = serde_json::to_string_pretty(&daimon_core::contract::schema()).unwrap() + "\n";
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &current).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == current,
        "schema/adapter-contract.json is stale; regenerate it"
    );
}
