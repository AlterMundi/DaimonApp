use super::*;

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    std::fs::write(path, text).expect("file");
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
}

/// A plugin with a skill and an MCP server, changed by `change`.
fn changed(change: impl FnOnce(&Path)) -> Result<String, String> {
    let dir = tempfile::tempdir().expect("directory");
    mode(dir.path(), 0o755);
    let at = dir.path().join("own");
    put(&at.join(".claude-plugin/plugin.json"), r#"{"name":"own"}"#);
    put(&at.join("skills/one/SKILL.md"), "One");
    put(&at.join(".mcp.json"), "{}");
    put(&dir.path().join("outside/file"), "x");
    mode(&at, 0o755);
    change(&at);
    check(&at).map(|p| p.name)
}

#[test]
fn a_plugin_passes_only_under_its_owners_custody() {
    assert_eq!(changed(|_| ()), Ok("own".into()));
    let link = |from: &'static str, to: &'static str| {
        changed(move |at| symlink(from, at.join(to)).expect("link"))
    };
    assert_eq!(link("one", "skills/two"), Ok("own".into()));
    assert!(link("../../outside", "skills/two").is_err_and(|e| e.contains("leads out")));
    assert!(link("nowhere", "skills/two").is_err_and(|e| e.contains("cannot be read")));
    for (path, bits) in [("", 0o775), ("", 0o757), ("skills/one/SKILL.md", 0o646)] {
        let reason = changed(|at| mode(&at.join(path), bits)).expect_err(path);
        assert!(reason.contains("write"), "{path}: {reason}");
    }
}

#[test]
fn a_plugin_that_could_run_something_on_its_own_is_left_out() {
    for name in ["hooks/hooks.json", "monitors/monitors.json", ".lsp.json"] {
        let reason = changed(|at| put(&at.join(name), "{}")).expect_err(name);
        assert!(reason.contains("runs on its own"), "{name}: {reason}");
    }
    let manifest =
        |text: &'static str| changed(|at| put(&at.join(".claude-plugin/plugin.json"), text));
    assert!(manifest(r#"{"name":"own","hooks":{}}"#).is_err_and(|e| e.contains("sets hooks")));
    assert!(manifest(r#"{"name":"own","mcpServers":{}}"#).is_ok());
    assert!(manifest("[]").is_err());
    assert!(manifest(r#"{"name":"a b"}"#).is_err());
}

#[test]
fn a_catalog_becomes_the_shared_plugin_without_the_skills_that_fail() {
    let dir = tempfile::tempdir().expect("directory");
    let (catalog, made) = (dir.path().join("skills"), dir.path().join("made"));
    put(&catalog.join("alpha/SKILL.md"), "Alpha");
    put(&catalog.join("notes/README.md"), "no skill");
    put(&dir.path().join("elsewhere/SKILL.md"), "Elsewhere");
    put(&catalog.join("gamma/SKILL.md"), "Gamma");
    mode(&catalog, 0o755);
    symlink("../elsewhere", catalog.join("beta")).expect("link");
    symlink("../../elsewhere", catalog.join("gamma/more")).expect("link");
    let absent = dir.path().join("absent");
    // Made again at each start, here twice.
    for _ in 0..2 {
        let plugins = select(&[catalog.clone(), absent.clone(), catalog.clone()], &made);
        assert_eq!(plugins.directories, std::slice::from_ref(&made));
        assert_eq!(
            names(&made.join("skills")),
            Ok(vec!["alpha".into(), "beta".into()])
        );
        let states: Vec<_> = plugins.report.iter().map(|r| &r["state"]).collect();
        assert_eq!(states, ["configured", "left_out", "left_out"]);
        assert_eq!(plugins.report[0]["skills_left_out"][0]["name"], "gamma");
    }
    assert_eq!(
        std::fs::read_to_string(made.join("skills/alpha/SKILL.md")).expect("skill"),
        "Alpha"
    );
    assert!(
        catalog.join("alpha/SKILL.md").exists(),
        "the catalog was emptied"
    );
}
