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
    let me = Some(std::process::id());
    assert!(of(root, OWN, me).unwrap().is_empty(), "none was ever made");
    let runs = Ends(Command::new("sleep").arg("60").spawn().unwrap());
    let pid = runs.0.id();
    group(root, "run-daimon-t1.a.scope", "");
    group(root, "run-daimon-t1.b.scope", "");
    group(root, "run-daimon-t1.b.scope/below", &format!("{pid}\n"));
    // Of another Topic, and of nobody.
    group(root, "run-daimon-t11.c.scope", &format!("{pid}\n"));
    group(root, "run-daimon-d.scope", &format!("{pid}\n"));
    assert!(of(root, OWN, me).unwrap().is_empty(), "it is below me");
    let said = of(root, OWN, None).unwrap();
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
    assert!(of(root, OWN, me).unwrap().is_empty(), "it is counted once");
    // An entry that is the unit of no Topic has none by name.
    for own in ["0::/user/app.scope", "0::/user/work.slice/other.service"] {
        assert!(of(root, own, None).unwrap().is_empty());
    }
    drop(runs);
    let gone = of(root, OWN, None).unwrap();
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
    assert!(of(root.path(), OWN, None).is_err());
}
