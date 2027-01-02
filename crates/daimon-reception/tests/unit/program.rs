use std::time::Instant;

use super::*;

fn sh(script: &str) -> Vec<String> {
    ["sh", "-c", script, "sh"].map(str::to_owned).to_vec()
}

const LONG: Duration = Duration::from_secs(20);

#[tokio::test]
async fn it_is_told_and_answers_and_says_why_it_did_not() {
    let out = run(&sh("cat; printf %s \"$1\""), &["b".as_ref()], b"a", 2, LONG).await;
    assert_eq!(out.unwrap(), b"ab");
    // one that reads nothing of a long input
    let long = vec![b'x'; 1 << 20];
    let out = run(&sh("printf a"), &[], &long, 2, LONG).await;
    assert_eq!(out.unwrap(), b"a");
    let why = run(&sh("echo no-voice; exit 3"), &[], b"", 100, LONG).await;
    assert!(why.unwrap_err().contains("no-voice"));
    let why = run(&sh("printf abc"), &[], b"", 2, LONG).await;
    assert!(why.unwrap_err().contains("too much"));
    assert!(run(&["/none".into()], &[], b"", 2, LONG).await.is_err());
    assert!(run(&[], &[], b"", 2, LONG).await.is_err());
}

/// What it started and left behind ends too, in time or when nobody waits.
#[tokio::test]
async fn nothing_of_it_outlives_who_asked() {
    let dir = tempfile::tempdir().unwrap();
    let says = |name: &str| {
        let pid = dir.path().join(name);
        let script = format!(
            "sleep 600 & echo $! > {}.part; mv {0}.part {0}; wait",
            pid.display()
        );
        (sh(&script), pid)
    };
    let gone = async |path: &std::path::Path| {
        let until = Instant::now() + LONG;
        loop {
            let pid = std::fs::read_to_string(path).unwrap_or_default();
            let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
            // an orphan that ended may still wait to be taken away
            if !pid.is_empty() && stat.map_or(true, |s| s.contains(") Z ")) {
                return;
            }
            assert!(Instant::now() < until, "it is still there");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (script, pid) = says("late");
    let why = run(&script, &[], b"", 2, Duration::from_secs(2)).await;
    assert!(why.unwrap_err().contains("in time"));
    gone(&pid).await;

    let (script, pid) = says("left");
    let asks = tokio::spawn(async move { run(&script, &[], b"", 2, LONG * 10).await });
    while !pid.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    asks.abort();
    gone(&pid).await;
}
