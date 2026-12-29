//! The published JSON Schema matches the Rust types. Regenerate with
//! `UPDATE_SCHEMA=1 cargo test -p daimon-client --test schema`.

#[test]
fn published_schema_is_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../dashboard/contracts/gateway-client-v1.json");
    let current = serde_json::to_string_pretty(&daimon_client::schema()).unwrap() + "\n";
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, &current).unwrap();
    }
    assert!(
        std::fs::read_to_string(&path).unwrap() == current,
        "dashboard/contracts/gateway-client-v1.json is stale; regenerate it"
    );
}
