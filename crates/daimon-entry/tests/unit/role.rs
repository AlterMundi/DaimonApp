use super::*;

#[test]
fn the_general_role_is_configured_per_entry() {
    let role: Role = serde_json::from_value(serde_json::json!({"name": "general"})).unwrap();
    assert_eq!(role.name, Name::General);
    let duties = role.duties().unwrap();
    for named in [
        "interaction_controller",
        "consult",
        "matrix_response",
        "Sysops duties",
    ] {
        assert!(duties.contains(named), "{named}");
    }
    assert!(serde_json::from_value::<Role>(serde_json::json!({"name": "other"})).is_err());
    assert!(
        serde_json::from_value::<Role>(serde_json::json!({"name": "general", "typo": 1})).is_err()
    );
}

#[test]
fn an_owner_duties_file_must_be_valid() {
    let dir = std::env::temp_dir().join(format!("daimon-entry-role-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("duties.md");
    std::fs::write(&file, "Own duties").unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let role = Role {
        name: Name::General,
        duties: Some(file.clone()),
    };
    assert_eq!(role.duties().unwrap(), "Own duties");
    std::fs::write(&file, "  ").unwrap();
    assert!(role.duties().is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
