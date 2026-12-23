//! The verified end of one exact process tree.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

use daimon_core::process::ProcessId;

#[test]
fn a_tree_ends_whole_and_only_the_exact_process_is_touched() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 60 & echo $!; wait"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let shell = ProcessId::of_child(&child).unwrap().unwrap();
    let pid = line.trim().parse().unwrap();
    let line = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields = line.rsplit_once(')').unwrap().1;
    let sleep = ProcessId {
        pid,
        start: fields.split_whitespace().nth(19).unwrap().parse().unwrap(),
        boot: shell.boot.clone(),
    };
    // The same number started at another time, or in another boot, is
    // someone else: that one already ended, and this one is left alone.
    let second = Duration::from_secs(1);
    let start = shell.start + 1;
    assert!(
        ProcessId {
            start,
            ..shell.clone()
        }
        .terminate(second)
    );
    let boot = "another".to_string();
    assert!(
        ProcessId {
            boot,
            ..shell.clone()
        }
        .terminate(second)
    );
    assert!(shell.runs() && sleep.runs());
    assert!(shell.terminate(5 * second));
    assert!(!shell.runs() && !sleep.runs());
    child.wait().unwrap();
}
