use super::*;

const NOW: Timestamp = Timestamp(1_000_000_000);

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(Into::into).collect()
}

fn lease(text: &str, want: Option<&str>) -> Option<(Lease, Vec<String>)> {
    made(
        asked(&words(text))?,
        "100:8",
        want,
        "a-1",
        Path::new("/r/a-1.json"),
        NOW,
    )
}

#[test]
fn a_unit_has_an_owner_a_purpose_and_an_expiry() {
    let (l, args) = lease("--user --collect sleep 60", None).unwrap();
    assert_eq!(
        (l.unit.as_str(), l.owner.0.as_str()),
        ("daimon-a-1.service", "100:8")
    );
    assert_eq!(l.expires_at, NOW.plus(DAY));
    assert_eq!(l.purpose, "runs sleep; no purpose was given");
    assert_eq!(
        args,
        [
            "--unit=daimon-a-1",
            "--property=Documentation=file:/r/a-1.json"
        ]
    );

    let (l, args) = lease(
        "--user -u bench.service --description=Bench -p MemoryHigh=1G -- /bin/x --token=secret",
        Some("3d"),
    )
    .unwrap();
    assert_eq!(
        (l.unit.as_str(), l.purpose.as_str()),
        ("bench.service", "Bench")
    );
    assert_eq!(l.expires_at, NOW.plus(3 * DAY));
    assert_eq!(args.len(), 1, "it keeps the name it has: {args:?}");
    let (l, _) = lease(
        "--user -ubench -p Description=B -- /bin/x --token=secret",
        Some("30d"),
    )
    .unwrap();
    assert_eq!(
        (l.unit.as_str(), l.purpose.as_str(), l.length_ms),
        ("bench.service", "B", LONGEST)
    );
    // Its arguments may hold a secret.
    let (l, _) = lease("--user -- /bin/x --token=secret", None).unwrap();
    assert_eq!(l.purpose, "runs x; no purpose was given");
}

#[test]
fn a_timer_and_a_scope_are_units_too() {
    let (l, args) = lease("--user --on-active 1h --unit t.service true", None).unwrap();
    assert_eq!(l.units(), ["t.timer", "t.service"]);
    assert_eq!(args[0], "--timer-property=Documentation=file:/r/a-1.json");
    assert_eq!(
        lease("--user --scope --unit=s true", None)
            .unwrap()
            .0
            .units(),
        ["s.scope"]
    );
}

#[test]
fn what_is_not_a_unit_of_the_user_here_has_no_lease() {
    for text in [
        "--unit=x true",
        "--user -M box true",
        "--user -Hthere true",
        "--user --version",
        "--user --unit=a/b true",
    ] {
        assert_eq!(lease(text, None), None, "{text}");
    }
    // An option of the command is not one of systemd-run.
    assert_eq!(lease("true --user", None), None);
    // A time nobody can read is the usual one.
    let (l, _) = lease("--user true", Some("soon")).unwrap();
    assert_eq!(l.length_ms, USUAL);
}

/// Its unit could not name it as it is written, and would be taken for another.
#[test]
fn a_record_that_a_unit_cannot_name_is_not_made() {
    for file in ["/r/a b.json", "/r/%h.json", "/r/ñ.json"] {
        let asked = asked(&words("--user true")).unwrap();
        assert_eq!(made(asked, "1", None, "a", Path::new(file), NOW), None);
    }
}

/// `ExecSearchPath` sets the PATH of the unit, and Environment wins over it.
#[test]
fn a_path_of_the_callers_is_seen() {
    let path = |text: &str| asked(&words(text)).unwrap().search_path;
    assert!(path("--user -p ExecSearchPath=/venv true"));
    assert!(path("--user --property=ExecSearchPath=/venv true"));
    assert!(!path("--user -p Environment=A=ExecSearchPath=/v true"));
}

#[test]
fn no_value_is_in_the_purpose_whatever_its_option() {
    for text in [
        "--user -GE TOKEN=secret /bin/x",
        "--user --set TOKEN=secret /bin/x",
        "--user -GqpEnvironment=TOKEN=secret /bin/x",
        "--user --property Environment=TOKEN=secret /bin/x",
        "--user --setenv=TOKEN=secret -- /bin/x --token=secret",
        "--user TOKEN=secret /bin/x",
        "--user https://me:secret@there/?a=secret",
        "--user --scope TOKEN=prefix/secret /bin/true",
        "--user TOKEN=/a/secret /bin/true",
        "--user https://there/secret",
        "--user me@there:a/secret",
        "--user a?b/secret",
    ] {
        let (l, args) = lease(text, None).unwrap();
        let said = format!("{l:?}{args:?}{}{}", l.notice(NOW), l.unit);
        assert!(!said.contains("secret"), "{text}: {said}");
    }
    // What this cannot read has no lease, so it is not taken for another.
    for text in ["--user --new-option secret x", "--user -Z secret x"] {
        assert_eq!(lease(text, None), None, "{text}");
    }
    let (l, args) = lease("--user -Gubench --desc=Bench x", None).unwrap();
    assert_eq!((&*l.unit, &*l.purpose), ("bench.service", "Bench"));
    assert_eq!(args.len(), 1, "it keeps the name it has: {args:?}");
}

#[test]
fn only_a_run_that_names_the_record_is_one_of_its_unit() {
    let mine = "file:/r/a-1.json";
    let said = |state: &str, record: &str, run: &str| {
        let out = format!("ActiveState={state}\nDocumentation=man:x {record}\nInvocationID={run}");
        run_said("b.timer", &out, mine)
    };
    for state in ["active", "activating", "deactivating"] {
        assert_eq!(said(state, mine, "aa"), Ok(Some("aa".into())));
    }
    assert_eq!(said("active", "file:/r/a-2.json", "aa"), Ok(None));
    assert_eq!(said("active", "", "aa"), Ok(None));
    assert_eq!(said("failed", mine, "aa"), Ok(None));
    // What systemd does not say is not taken for an end, nor for another's.
    assert!(said("active", mine, "").is_err());
    assert!(run_said("b.timer", "", mine).is_err());
    let all = [
        "ActiveState=inactive",
        "Documentation=file:/r/a-2.json",
        "InvocationID=",
    ];
    assert_eq!(run_said("b.timer", &all.join("\n"), mine), Ok(None));
    for unsaid in all {
        for state in ["active", "inactive"] {
            let rest: Vec<_> = all.into_iter().filter(|l| *l != unsaid).collect();
            let out = rest.join("\n").replace("inactive", state);
            assert!(run_said("b.timer", &out, mine).is_err(), "{out}");
        }
    }
}

/// Whole between two looks, ended early or replaced: the time that the person
/// had everything paused is no part of the lease.
#[test]
fn no_time_counts_while_everything_is_paused() {
    let dir = tempfile::tempdir().unwrap();
    let store = daimon_engine_flag::FlagStore::open(&dir.path().join("flag")).unwrap();
    let flag = Flag(std::sync::Mutex::new(store));
    let quarter = HOUR / 4;
    let orders = [
        (HOUR + MINUTE, Some(quarter)),
        (3 * HOUR, Some(2 * HOUR)),
        (4 * HOUR, Some(HOUR / 2)),
        (4 * HOUR + quarter, None),
    ];
    for (n, (from, ms)) in (0..).zip(orders) {
        let at = NOW.plus(from).0;
        let asks = ms.map_or(daimon_engine_flag::PauseAsk::End, |ms| {
            daimon_engine_flag::PauseAsk::Stand("100".into(), at + ms)
        });
        let order = |s: &mut daimon_engine_flag::FlagStore| s.decide_pause((at, n), &asks, at);
        flag.with(order).unwrap().unwrap();
    }
    let (l, _) = lease("--user true", None).unwrap();
    let is_over = |at| over(&flag, &ConversationKey::new("100:8"), &l, NOW.plus(at));
    let end = DAY + quarter + HOUR + quarter;
    assert_eq!(is_over(end - 1), Ok(None));
    assert_eq!(is_over(end), Ok(Some(NOW.plus(end))));
    // It says when its time was over, whenever it is looked at.
    assert_eq!(is_over(end + 9 * DAY), Ok(Some(NOW.plus(end))));
    rusqlite::Connection::open(dir.path().join("flag"))
        .unwrap()
        .execute_batch("ALTER TABLE pauses RENAME TO gone")
        .unwrap();
    assert!(is_over(end).is_err());
}

#[test]
fn the_notice_says_what_since_when_and_what_to_do() {
    let (l, _) = lease("--user --unit=b --description=Bench true", None).unwrap();
    let said = l.notice(NOW.plus(DAY));
    for part in [
        "Bench",
        &time(NOW),
        &time(NOW.plus(DAY)),
        "`daimon-lease renew b.service 24h`",
        "`daimon-lease stop b.service`",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn the_harness_finds_the_wrapper_first() {
    let shims = Shims {
        dir: "/rel/scripts/units".into(),
        records: "/r".into(),
    };
    let args = shims.given(&words("--env PATH=/a:/b --env HOME=/h"));
    assert_eq!(args[1], "PATH=/rel/scripts/units:/a:/b");
    assert!(args.contains(&"BASH_ENV=/rel/scripts/units/bash-env".into()));
    assert!(args.contains(&"DAIMON_LEASES=/r".into()));
    let none = words("--env HOME=/h");
    assert_eq!(shims.given(&none), none);
}
