use std::process::{Child, Command};

use super::*;

const OWN: &str = "0::/user/work.slice/daimon-t1.service\n";

struct Ends(Child);

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn group(root: &Path, name: &str, pids: &str) -> PathBuf {
    let at = root.join("user/work.slice").join(name);
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("cgroup.procs"), pids).unwrap();
    at
}

#[test]
fn a_command_is_left_where_nobody_that_runs_answers_for_it() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let me = std::process::id();
    let of = |own: &str| of_own(root, own, me);
    let nobody = || {
        let said = among(&root.join("user/work.slice"), "daimon-t1", None);
        said.unwrap().unwrap_or_default()
    };
    assert!(of(OWN).unwrap().is_empty(), "none was ever made");
    let runs = Ends(Command::new("sleep").arg("60").spawn().unwrap());
    let pid = runs.0.id();
    group(root, "run-daimon-t1.a.scope", "");
    group(root, "run-daimon-t1.b.scope", "");
    group(root, "run-daimon-t1.b.scope/below", &format!("{pid}\n"));
    // Of another Topic, and of nobody.
    group(root, "run-daimon-t11.c.scope", &format!("{pid}\n"));
    group(root, "run-daimon-d.scope", &format!("{pid}\n"));
    assert!(of(OWN).unwrap().is_empty(), "it is below me");
    let said = nobody();
    let [one] = &said[..] else {
        panic!("{said:?}");
    };
    let ends = "systemctl --user stop run-daimon-t1.b.scope (`sleep 60`)";
    assert_eq!(
        *one,
        format!("PID {pid} goes on unattended until it ends, or: {ends}")
    );
    // One that left its parents, in the group of a command that is answered for.
    group(root, "run-daimon-t1.b.scope", &format!("1\n{pid}\n"));
    assert!(of(OWN).unwrap().is_empty(), "it is counted once");
    // An entry that is the unit of no Topic has none by name.
    for own in ["0::/user/app.scope", "0::/user/work.slice/other.service"] {
        assert!(of(own).unwrap().is_empty());
    }
    drop(runs);
    let gone = nobody();
    assert!(
        !gone.iter().any(|l| l.contains(&pid.to_string())),
        "{gone:?}"
    );
}

#[test]
fn what_cannot_be_read_is_not_none() {
    let root = tempfile::tempdir().unwrap();
    let at = group(root.path(), "run-daimon-t1.a.scope", "");
    std::fs::remove_file(at.join("cgroup.procs")).unwrap();
    std::fs::create_dir(at.join("cgroup.procs")).unwrap();
    assert!(of_own(root.path(), OWN, 1).is_err());
}

/// Each thing that is looked for is there, and cannot be looked at.
#[test]
fn what_cannot_be_listed_is_not_none() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let slice = root.path().join("user/work.slice");
    std::fs::create_dir_all(root.path().join("user")).unwrap();
    let reads = || {
        let by_unit = among(&slice, "daimon-t1", None).map(Option::unwrap_or_default);
        let own = of_own(root.path(), OWN, 1);
        assert_eq!(by_unit.is_ok(), own.is_ok());
        own.map(|said| said.len())
    };
    assert_eq!(reads().unwrap(), 0, "none was ever made");
    symlink(&slice, &slice).unwrap();
    assert!(reads().is_err(), "the slice of all leads nowhere");
    std::fs::remove_file(&slice).unwrap();
    std::fs::write(&slice, "").unwrap();
    assert!(reads().is_err(), "it is no directory");
    std::fs::remove_file(&slice).unwrap();
    if rustix::process::geteuid().is_root() {
        return; // It lists whatever it wants.
    }
    // Its processes can be read, and what is below it cannot be listed.
    let scope = group(root.path(), "run-daimon-t1.a.scope", "");
    for at in [&scope, &slice] {
        assert_eq!(reads().unwrap(), 0);
        std::fs::set_permissions(at, PermissionsExt::from_mode(0o300)).unwrap();
        assert!(reads().is_err(), "{}", at.display());
        std::fs::set_permissions(at, PermissionsExt::from_mode(0o700)).unwrap();
    }
}

#[test]
fn the_unit_asked_about_is_that_of_the_configuration() {
    let of = |at| unit_of(Path::new(at)).unwrap();
    assert_eq!(of("/s/daimon-t1/entry.json").as_deref(), Some("daimon-t1"));
    assert_eq!(of("/s/other/entry.json"), None);
    assert_eq!(of("/entry.json"), None);
}
