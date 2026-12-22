use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;

use serde_json::json;

use super::*;

/// The value moves with every file a start opens, by the path it opens: its
/// content, mode and type, and every link on the way, also to equal content.
#[test]
fn any_change_of_a_source_is_another_value() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let named = [
        "mcp.json", "secret", "seed", "identity", "a", "option", "server",
    ];
    for name in named {
        std::fs::write(at(name), "1").unwrap();
    }
    let list =
        json!({ "servers": [{ "name": "s", "command": "/bin/true", "args": [at("server")] }] });
    std::fs::write(at("mcp.json"), list.to_string()).unwrap();
    for name in ["run", "store"] {
        std::fs::create_dir(at(name)).unwrap();
    }
    let config = json!({
        "dir": at("store"), "flag_store": at("flag"), "ready_file": at("run/ready"),
        "adapter": {
            "program": at("a"), "mcp_servers": at("mcp.json"),
            "args": [format!("--file={}", at("option").display())],
        },
        "relay_secret": at("secret"), "standing_identity": at("identity"),
        "conversation": { "id": "1:2", "seed_file": at("seed") },
    });
    std::fs::write(at("entry.json"), config.to_string()).unwrap();
    std::fs::write(at("flag"), "SQLite format 3\0 1").unwrap();
    let now = || fingerprint(&at("entry.json"), None);
    let mode = |file: &PathBuf, mode| {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&at("run"), 0o755);
    let first = now();
    let same = |what: &str| assert_eq!(now(), first, "{what}");
    let other = |what: &str| assert_ne!(now(), first, "{what}");
    for name in named.into_iter().chain(["entry.json"]) {
        let (file, kept, copy) = (at(name), at("kept"), at("copy"));
        let was = file.metadata().unwrap().permissions().mode();
        mode(&file, 0o600);
        other(&format!("the mode of {name}"));
        mode(&file, was);
        same(name);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text} ")).unwrap();
        other(&format!("the content of {name}"));
        std::fs::write(&file, &text).unwrap();
        same(name);
        std::fs::rename(&file, &kept).unwrap();
        other(&format!("{name} is gone"));
        std::fs::create_dir(&file).unwrap();
        other(&format!("{name} is a directory"));
        std::fs::remove_dir(&file).unwrap();
        symlink(&kept, &file).unwrap();
        let linked = now();
        assert_ne!(linked, first, "{name} is a link");
        std::fs::copy(&kept, &copy).unwrap();
        std::fs::remove_file(&file).unwrap();
        symlink(&copy, &file).unwrap();
        assert_ne!(now(), linked, "{name} leads elsewhere");
        std::fs::rename(&kept, &file).unwrap();
        same(name);
    }
    mode(&at("run"), 0o700);
    other("the directory of what a start makes");
    mode(&at("run"), 0o755);
    // What a running topic writes all the time.
    std::fs::write(at("run/ready"), "2").unwrap();
    std::fs::write(at("store/core.sqlite"), "2").unwrap();
    std::fs::write(at("flag"), "SQLite format 3\0 2").unwrap();
    same("state");
}
