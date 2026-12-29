use super::*;

const HEAD: &str = "| a | s | o | keep | P | core | — |";
const NOW: u64 = 1_000_000_000;

fn catalog(lines: &[&str]) -> String {
    lines.join("\n")
}

/// `open | production | status | used | set | decision` after the first cells.
fn row(id: &str, rest: &str) -> String {
    format!(
        "{} {rest} |",
        HEAD.replacen("| a |", &format!("| {id} |"), 1)
    )
}

fn report(catalog: &str, change: impl FnOnce(&mut Value)) -> String {
    let mut r = json!({"schema": SCHEMA, "conversation": "1:2", "commit": "c1", "accepted_commit": "c1",
        "catalogue_sha256": catalogue_sha256(catalog), "made_at": NOW,
        "evidence": {"command:status": 3, "surface:web": 0, "goal": 2, "harness:one": 0},
        "settings": {"alerts": true, "app_stream": false}});
    change(&mut r);
    r.to_string()
}

fn judge(catalog: &str, change: impl FnOnce(&mut Value)) -> Result<Accepted, String> {
    judged(catalog, "c1", "1:2", &report(catalog, change), NOW)
}

fn refusal(r: Result<Accepted, String>) -> String {
    match r {
        Ok(a) => panic!("accepted: {a:?}"),
        Err(e) => e,
    }
}

#[test]
fn a_used_row_with_nothing_to_show_it_refuses_and_says_how_to_clear_it() {
    let c = row(
        "cmd-status",
        "— | telegram: missing | missing | command:status | — | —",
    );
    let why = refusal(judge(&c, |_| {}));
    for part in [
        "- cmd-status (used: command:status 3)",
        "no production scenario on telegram",
        "--word",
        "aborting need no report",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(judge(&c, |r| r["evidence"]["command:status"] = json!(0)).is_ok());
    // A use nobody measured is not "unused".
    let gone = |r: &mut Value| {
        r["evidence"]
            .as_object_mut()
            .map(|e| e.remove("command:status"));
    };
    assert!(refusal(judge(&c, gone)).contains("does not say how much command:status"));
}

#[test]
fn a_surface_counts_when_it_is_used() {
    let c = row(
        "web",
        "— | telegram: `a::b`<br>web: missing | missing | always | — | —",
    );
    assert!(judge(&c, |_| {}).is_ok());
    assert!(refusal(judge(&c, |r| r["evidence"]["surface:web"] = json!(1))).contains("on web"));
    // One nobody measured is not "unused".
    let gone = |r: &mut Value| {
        r["evidence"]
            .as_object_mut()
            .map(|e| e.remove("surface:web"));
    };
    assert!(refusal(judge(&c, gone)).contains("does not say how much surface:web"));
}

#[test]
fn an_open_part_or_a_setting_that_is_off_is_not_shown() {
    let open = row(
        "o",
        "half of it | telegram: `a::b` | shown | always | — | —",
    );
    assert!(refusal(judge(&open, |_| {})).contains("open: half of it"));
    let set = row(
        "s",
        "— | telegram: `a::b` | shown | always | alerts, app_stream | —",
    );
    assert!(refusal(judge(&set, |_| {})).contains("no app_stream"));
    assert!(judge(&set, |r| r["settings"]["app_stream"] = json!(true)).is_ok());
    let gone = |r: &mut Value| {
        r["settings"]
            .as_object_mut()
            .map(|e| e.remove("app_stream"));
    };
    assert!(refusal(judge(&set, gone)).contains("whether app_stream is set"));
}

#[test]
fn a_word_lets_go_of_its_row_only_and_never_in_bulk() {
    let c = catalog(&[
        &row("x", "— | telegram: missing | missing | always | — | —"),
        &row("y", "— | telegram: missing | missing | always | — | —"),
    ]);
    let one = refusal(judge(&c, |r| {
        r["words"] = json!({"x": "telegram:7"});
    }));
    assert!(one.contains("- y ") && !one.contains("- x "), "{one}");
    let bulk = |r: &mut Value| r["words"] = json!({"x": "telegram:7", "y": "telegram:7"});
    assert!(refusal(judge(&c, bulk)).contains("more than one row"));
    let nobody = |r: &mut Value| r["words"] = json!({"x": "they said so", "y": "telegram:8"});
    assert!(refusal(judge(&c, nobody)).contains("cites no message"));
    let other = |r: &mut Value| r["words"] = json!({"all": "telegram:7"});
    assert!(refusal(judge(&c, other)).contains("names no row"));
    // One message has one way to be written, and what it decided it decided.
    for other in [
        "telegram:07",
        "telegram:0",
        "telegram:",
        "telegram:+7",
        "telegram:٧",
    ] {
        let twice = |r: &mut Value| r["words"] = json!({"x": "telegram:7", "y": other});
        assert!(
            refusal(judge(&c, twice)).contains("cites no message"),
            "{other}"
        );
    }
    let listed = catalog(&[
        &c,
        "| z | s | o | drop | P | core | — | — | — | — | — | — | 2026-12-23 telegram:7 class |",
    ]);
    let again = |r: &mut Value| r["words"] = json!({"x": "telegram:7", "y": "telegram:8"});
    assert!(refusal(judge(&listed, again)).contains("already decides z"));
    let both = judge(&c, |r| {
        r["words"] = json!({"x": "telegram:7", "y": "telegram:8"});
    });
    assert_eq!(both.map(|a| a.words.len()), Ok(2));
}

/// Two numbered answers of one message are two words; the whole message and
/// one of them, or one of them to another question, are the same one.
#[test]
fn a_numbered_answer_is_one_word() {
    let c = catalog(&[
        &row("x", "— | telegram: missing | missing | always | — | —"),
        &row("y", "— | telegram: missing | missing | always | — | —"),
    ]);
    let judged = |c: &str, x: &str, y: &str| judge(c, |r| r["words"] = json!({"x": x, "y": y}));
    assert!(judged(&c, "telegram:5/7#1", "telegram:5/7#2").is_ok());
    for (x, y) in [
        ("telegram:5/7#1", "telegram:5/7#1"),
        ("telegram:5/7#1", "telegram:6/7#1"),
        ("telegram:7", "telegram:5/7#1"),
        ("telegram:5/7#1", "telegram:7"),
    ] {
        assert!(
            refusal(judged(&c, x, y)).contains("more than one row"),
            "{x} {y}"
        );
    }
    for bad in [
        "telegram:7#1",
        "telegram:5/7",
        "telegram:5/7#0",
        "telegram:5/7#",
        "telegram:05/7#1",
    ] {
        assert!(
            refusal(judged(&c, "telegram:9", bad)).contains("cites no message"),
            "{bad}"
        );
    }
    for (cited, free) in [
        ("telegram:7", false),
        ("telegram:5/7#1", false),
        ("telegram:5/7#3", true),
    ] {
        let listed = catalog(&[
            &c,
            &format!(
                "| z | s | o | drop | P | core | — | — | — | — | — | — | 2026-12-23 {cited} class |"
            ),
        ]);
        let got = judged(&listed, "telegram:5/7#1", "telegram:5/7#2");
        assert_eq!(got.is_ok(), free, "{cited}: {got:?}");
    }
}

/// No row carries the word for a move: it is given at the move, in a message
/// the catalog cites nowhere, the row's own decision included.
#[test]
fn the_catalog_grants_no_move_and_its_messages_none_either() {
    for (what, message) in [("set", 123), ("set, move", 123), ("missing, move", 9)] {
        let c = row(
            "a-row",
            &format!(
                "half | telegram: `a::b` | missing | always | — | 2026-12-22 telegram:{message} {what}"
            ),
        );
        assert!(refusal(judge(&c, |_| {})).contains("- a-row "));
        let word = |n: u64| {
            judge(&c, |r| {
                r["words"] = json!({"a-row": format!("telegram:{n}")});
            })
        };
        assert!(refusal(word(message)).contains("already decides a-row"));
        assert!(word(message + 1).is_ok());
    }
}

#[test]
fn two_uses_together_count_only_together() {
    let c = row(
        "g",
        "— | telegram: missing | missing | goal+harness:one | — | —",
    );
    assert!(judge(&c, |_| {}).is_ok());
    assert!(judge(&c, |r| r["evidence"]["harness:one"] = json!(1)).is_err());
}

#[test]
fn a_report_speaks_for_its_topic_its_commit_its_catalog_and_its_day() {
    let c = row("x", "— | telegram: `a::b` | shown | always | — | —");
    assert!(judge(&c, |_| {}).is_ok());
    for (field, value) in [
        ("conversation", json!("1:3")),
        ("commit", json!("c2")),
        ("accepted_commit", json!("c2")),
        ("catalogue_sha256", json!("0")),
        ("made_at", json!(NOW - VALID_MS - 1)),
        ("made_at", json!(NOW + 120_000)),
        ("schema", json!("x")),
    ] {
        assert!(judge(&c, |r| r[field] = value).is_err(), "{field}");
    }
    assert!(judged(&c, "c1", "1:2", "", NOW).is_err());
    let until = judge(&c, |r| r["made_at"] = json!(NOW - 5)).map(|a| a.until);
    assert_eq!(until, Ok(NOW - 5 + VALID_MS));
}

#[test]
fn a_row_that_is_not_whole_is_used_and_not_shown() {
    let c = "| x | s | o | keep | P | core | — | — |";
    assert!(refusal(judge(c, |_| {})).contains("- x "));
}

#[test]
fn the_catalog_of_this_build_has_its_rows() {
    let rows = rows(CATALOG);
    assert!(rows.len() > 100, "{}", rows.len());
    assert!(
        rows.iter()
            .all(|r| !r.surfaces.is_empty() && !r.used.is_empty())
    );
}

fn at_birth(catalog: &str, change: impl FnOnce(&mut Value)) -> Result<Born, String> {
    let text = report(catalog, change);
    birth(catalog, "c1", "1:2", &text, NOW)
}

#[test]
fn at_a_birth_a_row_not_shown_is_open_and_the_rest_still_refuses() {
    let not_shown = row(
        "cmd-status",
        "— | telegram: missing | missing | command:status | — | —",
    );
    let partial = row(
        "files",
        "video is not read. The rest is | telegram: `a::b` | missing | always | alerts | —",
    );
    let c = catalog(&[&not_shown, &partial]);
    assert!(judge(&c, |_| {}).is_err(), "a move is refused");
    let born = at_birth(&c, |_| {}).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        born.open_at_birth.keys().collect::<Vec<_>>(),
        ["cmd-status", "files"]
    );
    let refused = |r: Result<Born, String>, part: &str| {
        let why = r.err().unwrap_or_default();
        assert!(why.contains(part), "{part}: {why}");
    };
    let set = |name: &'static str, value: Value| {
        let c = c.clone();
        move || at_birth(&c, |r| r[name] = value)
    };
    refused(set("commit", json!("c2"))(), "commit c2");
    refused(set("accepted_commit", json!("c2"))(), "accepted at c2");
    refused(set("catalogue_sha256", json!("x"))(), "another catalog");
    refused(set("made_at", json!(NOW - VALID_MS - 1))(), "24 hours");
    refused(
        set("settings", json!({"alerts": false, "app_stream": false}))(),
        "no alerts",
    );
    refused(set("words", json!({"files": "telegram:5"}))(), "no word");
}

/// What a topic lacks is read from the catalog of the release that serves it:
/// a row that a release shows is not there any more.
#[test]
fn what_is_open_at_birth_is_the_catalogs() {
    let c = catalog(&[
        &row("shown", "— | telegram: `a::b` | live | always | — | —"),
        &row(
            "partial",
            "no video | telegram: `a::b` | missing | always | — | —",
        ),
        &row("web", "— | web: missing | missing | surface:web | — | —"),
        &row(
            "one",
            "— | telegram: missing | missing | goal+harness:one | — | —",
        ),
        &row(
            "two",
            "— | telegram: missing | missing | harness:two | — | —",
        ),
        &row(
            "three",
            "— | telegram: missing | missing | harness:three | — | —",
        ),
        &row(
            "general",
            "— | telegram: missing | missing | general | — | —",
        ),
        &row("host", "— | owner: missing | missing | none | — | —"),
    ]);
    let ids = |harness: &str| open_rows(&c, harness).into_keys().collect::<Vec<_>>();
    assert_eq!(ids("three"), ["partial", "three", "web"]);
    assert_eq!(ids("acp-two"), ["partial", "two", "web"]);
    assert_eq!(ids("one"), ["one", "partial", "web"]);
    assert_eq!(ids("another"), ["one", "partial", "three", "two", "web"]);
    let later = c.replace("no video", "—");
    assert!(!open_rows(&later, "one").contains_key("partial"));
}
