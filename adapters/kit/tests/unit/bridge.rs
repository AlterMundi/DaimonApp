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
