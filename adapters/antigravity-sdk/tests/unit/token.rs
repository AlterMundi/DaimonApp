use std::os::unix::fs::PermissionsExt as _;

use super::*;

#[path = "fake.rs"]
mod fake;

fn write_token(dir: &Path, access: &str, expiry: &str) -> PathBuf {
    let file = token_file(dir);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let t = serde_json::json!({ "token": { "access_token": access, "token_type": "Bearer",
        "refresh_token": "1//refresh", "expiry": expiry, "expires_in": 3599 },
        "auth_method": "consumer" });
    std::fs::write(&file, t.to_string()).unwrap();
    file
}

fn client() -> OAuthClient {
    OAuthClient {
        id: "cid.apps.googleusercontent.com".into(),
        secret: "s3cret".into(),
    }
}

#[test]
fn rfc3339_times_with_nanoseconds_and_offsets() {
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        rfc3339_ms("2026-12-20T02:59:21.641670495Z"),
        Some(1_797_735_561_641)
    );
    assert_eq!(
        rfc3339_ms("2026-12-19T23:59:21.641-03:00"),
        rfc3339_ms("2026-12-20T02:59:21.641Z")
    );
    assert_eq!(rfc3339_ms("2026-13-01T00:00:00Z"), None);
    assert_eq!(rfc3339_ms("yesterday"), None);
}

#[test]
fn a_fresh_file_token_is_used_as_it_is_and_never_refreshed() {
    let d = tempfile::tempdir().unwrap();
    let file = write_token(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (url, seen) = fake::serve(|_, _, _| (500, "text/plain", String::new()));
    let source = TokenSource::new(file, Some(client()), &format!("{url}/token")).unwrap();
    assert_eq!(
        source.access(None).unwrap(),
        ("ya29.file".into(), Origin::File)
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn an_expired_token_is_refreshed_once_kept_in_memory_and_the_file_untouched() {
    let d = tempfile::tempdir().unwrap();
    let file = write_token(d.path(), "ya29.old", "2001-01-01T00:00:00Z");
    let before = std::fs::read(&file).unwrap();
    let (url, seen) = fake::serve(|_, _, n| {
        (
            200,
            "application/json",
            format!(r#"{{"access_token":"ya29.new{n}","expires_in":3599,"token_type":"Bearer"}}"#),
        )
    });
    let source = TokenSource::new(file.clone(), Some(client()), &format!("{url}/token")).unwrap();
    assert_eq!(
        source.access(None).unwrap(),
        ("ya29.new1".into(), Origin::Refreshed)
    );
    assert_eq!(
        source.access(None).unwrap(),
        ("ya29.new1".into(), Origin::Kept)
    );
    // Refused by Code Assist: refreshed again.
    assert_eq!(
        source.access(Some("ya29.new1")).unwrap(),
        ("ya29.new2".into(), Origin::Refreshed)
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let body = &seen[0].2;
    for part in [
        "grant_type=refresh_token",
        "refresh_token=1%2F%2Frefresh",
        "client_id=cid.apps.googleusercontent.com",
        "client_secret=s3cret",
    ] {
        assert!(body.contains(part), "{body}");
    }
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "agy's file was written"
    );
}

#[test]
fn agy_refreshing_its_file_wins_over_the_kept_token() {
    let d = tempfile::tempdir().unwrap();
    let file = write_token(d.path(), "ya29.old", "2001-01-01T00:00:00Z");
    let (url, _) = fake::serve(|_, _, _| {
        (
            200,
            "application/json",
            r#"{"access_token":"ya29.mine","expires_in":3599}"#.into(),
        )
    });
    let source = TokenSource::new(file, Some(client()), &format!("{url}/token")).unwrap();
    assert_eq!(source.access(None).unwrap().0, "ya29.mine");
    write_token(d.path(), "ya29.agy", "2999-01-01T00:00:00Z");
    assert_eq!(
        source.access(None).unwrap(),
        ("ya29.agy".into(), Origin::File)
    );
}

#[test]
fn without_a_client_or_a_grant_the_error_says_what_to_do() {
    let d = tempfile::tempdir().unwrap();
    let file = write_token(d.path(), "ya29.old", "2001-01-01T00:00:00Z");
    let none = TokenSource::new(file.clone(), None, GOOGLE_TOKEN_URL).unwrap();
    let e = none.access(None).unwrap_err();
    assert!(
        e.contains("oauth-client") && e.contains("running agy"),
        "{e}"
    );
    let (url, _) = fake::serve(|_, _, _| {
        (
            400,
            "application/json",
            r#"{"error":"invalid_grant"}"#.into(),
        )
    });
    let refused = TokenSource::new(file, Some(client()), &format!("{url}/token")).unwrap();
    let e = refused.access(None).unwrap_err();
    assert!(
        e.contains("invalid_grant") && e.contains("sign in again"),
        "{e}"
    );
}

#[test]
fn only_google_or_a_loopback_test_server_is_called() {
    let d = tempfile::tempdir().unwrap();
    let file = token_file(d.path());
    assert!(TokenSource::new(file.clone(), None, "https://evil.example/token").is_err());
    assert!(
        TokenSource::new(
            file.clone(),
            None,
            "https://generativelanguage.googleapis.com/x"
        )
        .is_err()
    );
    assert!(TokenSource::new(file, None, GOOGLE_TOKEN_URL).is_ok());
}

#[test]
fn the_client_file_must_be_private() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("client.json");
    std::fs::write(&f, r#"{"client_id":"a","client_secret":"b"}"#).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(OAuthClient::load(&f).is_err());
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        OAuthClient::load(&f).unwrap(),
        OAuthClient {
            id: "a".into(),
            secret: "b".into()
        }
    );
}
