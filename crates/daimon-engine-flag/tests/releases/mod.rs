//! The releases that a test has installed.

#![allow(clippy::unwrap_used)]

/// A folder of releases, and whether each says that it knows what came with
/// this one, with what every such folder has besides.
pub(crate) fn installed(at: &std::path::Path, all: &[(&str, bool)]) -> std::path::PathBuf {
    let releases = at.join("releases");
    for (name, knows) in all {
        let bin = releases.join(name).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let knows = if *knows {
            r#","heard":true,"door":true,"notice":true"#
        } else {
            ""
        };
        let says = format!(
            "#!/bin/sh\ntouch \"$0.asked\"\necho '{{\"ok\":false,\"state\":6{knows}}}'\nexit 1\n"
        );
        // Not written by this process, whose other tests start programs meanwhile:
        // one of them would keep it open, and it could not be started.
        let mut put = std::process::Command::new("sh");
        put.args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""]);
        put.arg(bin.join("daimon-entry")).arg(says);
        assert!(put.status().unwrap().success());
    }
    let _ = std::os::unix::fs::symlink(all[0].0, releases.join("current"));
    std::fs::write(releases.join("deploy-log.txt"), "").unwrap();
    releases
}
