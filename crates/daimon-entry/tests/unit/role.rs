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

/// Every conversation gets the common text, after its identity and before the
/// duties of its role; with neither there is no standing text at all.
#[test]
fn every_conversation_is_told_what_to_do_with_its_commissions() {
    let plain = join(Some("I am.".into()), None, None).unwrap();
    assert!(plain.starts_with("I am.\n\n## Commissions"), "{plain}");
    let general = join(Some("I am.".into()), None, Some("Duties".into())).unwrap();
    assert!(general.starts_with(&plain) && general.ends_with("\n\nDuties"));
    assert_eq!(join(None, None, None), None);
    for tool in ["report", "register_worker", "goal_wait", "consult"] {
        assert!(COMMON.contains(tool), "{tool}");
    }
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
