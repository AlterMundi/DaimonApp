use super::*;

#[test]
fn billed_routes_never_reach_the_harness() {
    for k in [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_GEMINI_BASE_URL",
        "GEMINI_ANYTHING",
        "CLOUDSDK_CONFIG",
    ] {
        assert!(routes_around(k), "{k}");
    }
    for k in ["HOME", "PATH", "LANG"] {
        assert!(!routes_around(k), "{k}");
    }
}

#[test]
fn relay_arguments() {
    let argv: Vec<String> = [
        "/lh",
        "--sha256",
        "ABC",
        "--storage",
        "/s",
        "--project",
        "p",
        "--agy",
        "/bin/agy",
        "--user-agent",
        "antigravity/cli/9",
    ]
    .map(String::from)
    .to_vec();
    let a = parse(&argv).unwrap();
    assert_eq!(a.program, PathBuf::from("/lh"));
    assert_eq!(a.sha256.as_deref(), Some("abc"));
    assert_eq!(a.storage, "/s");
    assert_eq!(a.project.as_deref(), Some("p"));
    assert_eq!(a.agy, Some(PathBuf::from("/bin/agy")));
    assert_eq!(a.user_agent.as_deref(), Some("antigravity/cli/9"));
    assert_eq!(a.upstream, CODE_ASSIST);
    assert_eq!(a.token_url, GOOGLE_TOKEN_URL);
    assert!(parse(&["/lh".into(), "--what".into()]).is_err());
    assert!(parse(&[]).is_err());
}

#[test]
fn the_wheel_names_the_version() {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path().join("google/antigravity/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir(d.path().join("google_antigravity-0.1.24.dist-info")).unwrap();
    assert_eq!(
        wheel_version(&bin.join("localharness")).as_deref(),
        Some("0.1.24")
    );
}
