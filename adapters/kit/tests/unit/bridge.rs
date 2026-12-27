use super::*;

#[test]
fn a_closing_adapter_removes_its_own_socket_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.sock");
    let first = UnixListener::bind(&path).unwrap();
    Bound::at(&path).unwrap().remove();
    assert!(!path.exists());

    let mine = Bound {
        path: path.clone(),
        file: (0, 0),
    };
    let _other = UnixListener::bind(&path).unwrap();
    mine.remove();
    assert!(path.exists(), "the one that another adapter bound stays");
    drop(first);
}

#[test]
fn only_a_long_state_path_puts_the_socket_outside_it() {
    let long = PathBuf::from(format!("/{}", "x".repeat(120)));
    assert!(!socket_path(&long, "k").starts_with(&long));
    assert!(socket_path(Path::new("/s"), "k").starts_with("/s"));
}

/// Two adapters open the same session, whose native id nobody knows yet, with
/// a state path too long for a socket. The second one binds before the first
/// has taken note of what it bound, or between its look at the path and the
/// removal: either way each removes its own and the other still answers.
#[test]
fn two_openings_of_one_session_never_touch_each_others_socket() {
    let long = PathBuf::from(format!("/{}", "x".repeat(120)));
    let bind = || {
        let path = socket_path(&long, &socket_key(None, "session-1").unwrap());
        let (tx, rx) = mpsc::channel();
        serve(&path, tx).unwrap();
        (path, rx)
    };
    let answers = |path: &Path, rx: &mpsc::Receiver<Msg>| {
        let mut to = UnixStream::connect(path).unwrap();
        writeln!(to, "{{\"kind\":\"hello\"}}").unwrap();
        matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Msg::Bridge { .. })
        )
    };
    // Before the first notes its own.
    let (a, a_rx) = bind();
    let (b, b_rx) = bind();
    let mine = Bound::at(&a).unwrap();
    assert!(answers(&a, &a_rx) && answers(&b, &b_rx));
    // Between its look and the removal: no other adapter has that path.
    let (c, c_rx) = bind();
    std::fs::remove_file(&mine.path).unwrap();
    assert!(!a.exists() && answers(&b, &b_rx) && answers(&c, &c_rx));
    for path in [b, c] {
        Bound::at(&path).unwrap().remove();
        assert!(!path.exists());
    }
    // With the lock of its native id the path is always the same.
    assert_eq!(socket_key(Some("n1"), "session-1").unwrap(), "n1");
}
