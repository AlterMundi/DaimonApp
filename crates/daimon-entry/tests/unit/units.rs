use super::*;

const NOW: Timestamp = Timestamp(1_000_000_000);
const GRACE: u64 = DAY;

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

const RUNS: Seen = Seen {
    runs: true,
    mine: true,
    down: false,
    waited: false,
    paused: false,
};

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

/// Looks each half hour from `from`, up to and at `to`: the last step.
fn looks(l: &mut Lease, from: u64, to: u64, seen: &Seen) -> Step {
    let mut step = Step::Leave;
    for half in from / (HOUR / 2)..=to / (HOUR / 2) {
        assert_ne!(step, Step::Stop, "at {half} half hours");
        step = l.look(NOW.plus(half * HOUR / 2), GRACE, seen);
    }
    step
}

#[test]
fn it_is_told_once_and_stopped_a_day_later() {
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(l.look(NOW.plus(DAY - 1), GRACE, &RUNS), Step::Leave);
    assert_eq!(l.look(NOW.plus(DAY), GRACE, &RUNS), Step::Tell);
    assert_eq!(looks(&mut l, DAY, 2 * DAY, &RUNS), Step::Stop);
    // Decided once: an entry that ended there goes on.
    assert_eq!(l.look(NOW.plus(2 * DAY), GRACE, &RUNS), Step::Stop);
    let ended = Seen {
        runs: false,
        ..RUNS
    };
    assert_eq!(l.look(NOW.plus(2 * DAY), GRACE, &ended), Step::Receipt);
    let receipt = l.receipt();
    for part in [&l.unit, &l.purpose, "100:8", "no renewal came"] {
        assert!(receipt.contains(part), "{receipt}");
    }
}

#[test]
fn a_time_when_nobody_looked_stops_nothing_at_once() {
    let other = Seen {
        mine: false,
        down: true,
        ..RUNS
    };
    for seen in [RUNS, other] {
        let (mut l, _) = lease("--user true", None).unwrap();
        // The first look comes ten days late, and the next ten after it.
        let first = l.look(NOW.plus(10 * DAY), GRACE, &seen);
        assert_eq!(first, if seen.mine { Step::Tell } else { Step::Keep });
        assert_eq!(l.look(NOW.plus(20 * DAY), GRACE, &seen), Step::Keep);
        assert_eq!(l.grace_used_ms, STEP);
        // A clock that went back.
        assert_eq!(l.look(NOW.plus(15 * DAY), GRACE, &seen), Step::Keep);
        assert_eq!(l.grace_used_ms, STEP);
    }
}

#[test]
fn another_entry_leaves_what_the_owner_waits_for() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let waited = Seen {
        waited: true,
        ..RUNS
    };
    let other = Seen {
        mine: false,
        down: true,
        ..RUNS
    };
    assert_eq!(l.look(NOW, GRACE, &waited), Step::Keep, "it is written");
    assert_eq!(l.look(NOW, GRACE, &waited), Step::Leave, "once");
    assert_eq!(looks(&mut l, DAY, 9 * DAY, &other), Step::Leave);
    // The owner is back, and its wait was over: it has the whole grace.
    assert_eq!(l.look(NOW.plus(9 * DAY), GRACE, &RUNS), Step::Tell);
    assert_eq!(looks(&mut l, 9 * DAY, 10 * DAY, &RUNS), Step::Stop);
}

#[test]
fn another_entry_leaves_what_is_of_one_that_runs() {
    // Of a release that knows no leases, or not known to be down.
    let up = Seen {
        mine: false,
        ..RUNS
    };
    let down = Seen { down: true, ..up };
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(looks(&mut l, DAY, 9 * DAY, &up), Step::Leave);
    assert_eq!(l.grace_used_ms, 0);
    let at = 9 * DAY;
    assert_eq!(looks(&mut l, at, at + DAY + MARGIN, &down), Step::Stop);
    // It is there again before the stop was done.
    assert_eq!(l.look(NOW.plus(at + 2 * DAY), GRACE, &up), Step::Leave);
}

#[test]
fn the_wait_of_another_topic_renews_before_the_owner_is_told() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let waits = Seen {
        mine: false,
        waited: true,
        ..RUNS
    };
    for half in 0..6 * 48 {
        let now = NOW.plus(half * HOUR / 2);
        assert_ne!(
            l.look(now, GRACE, &RUNS),
            Step::Tell,
            "at {half} half hours"
        );
        l.look(now, GRACE, &waits);
    }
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
    ] {
        let (l, args) = lease(text, None).unwrap();
        let said = format!("{l:?}{args:?}{}{}", l.notice(GRACE), l.receipt());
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
fn a_renewal_or_an_open_wait_keeps_it() {
    let (mut l, _) = lease("--user true", Some("2h")).unwrap();
    assert_eq!(l.look(NOW.plus(2 * HOUR), GRACE, &RUNS), Step::Tell);
    l.renew(NOW.plus(3 * HOUR), 5 * HOUR);
    assert_eq!(l.look(NOW.plus(8 * HOUR - 1), GRACE, &RUNS), Step::Leave);
    assert_eq!(l.look(NOW.plus(8 * HOUR), GRACE, &RUNS), Step::Tell);
    // Also one that comes after the notice.
    let waited = Seen {
        waited: true,
        ..RUNS
    };
    assert_eq!(l.look(NOW.plus(9 * HOUR), GRACE, &waited), Step::Keep);
    assert_eq!((l.expires_at, l.told_at), (NOW.plus(11 * HOUR), None));
}

#[test]
fn no_time_counts_while_everything_is_paused() {
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(l.look(NOW.plus(DAY), GRACE, &RUNS), Step::Tell);
    let paused = Seen {
        paused: true,
        ..RUNS
    };
    let hours = |h: u64| DAY + h * HOUR;
    assert_eq!(looks(&mut l, hours(0), hours(1), &RUNS), Step::Keep);
    assert_eq!(looks(&mut l, hours(1), hours(50), &paused), Step::Keep);
    // One hour of the day of grace went by before the pause.
    let last = hours(73) - HOUR / 2;
    assert_eq!(looks(&mut l, hours(50), last, &RUNS), Step::Keep);
    assert_eq!(l.look(NOW.plus(hours(73)), GRACE, &RUNS), Step::Stop);
}

#[test]
fn another_entry_acts_only_when_the_owners_did_not() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let other = Seen {
        mine: false,
        down: true,
        ..RUNS
    };
    assert_eq!(looks(&mut l, DAY, 2 * DAY, &other), Step::Keep);
    assert_eq!(
        l.look(NOW.plus(2 * DAY + MARGIN), GRACE, &other),
        Step::Stop
    );
    let gone = Seen {
        runs: false,
        ..other
    };
    let at = 2 * DAY + MARGIN;
    assert_eq!(
        l.look(NOW.plus(at + KEPT - 1), GRACE, &gone),
        Step::Leave,
        "its receipt waits"
    );
    assert_eq!(l.look(NOW.plus(at + KEPT), GRACE, &gone), Step::Forget);
    let back = Seen { mine: true, ..gone };
    assert_eq!(l.look(NOW.plus(4 * DAY), GRACE, &back), Step::Receipt);
    assert!(l.receipt().contains("nobody could be asked"));
}

#[test]
fn a_record_goes_with_its_unit_but_not_before_it_started() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let ended = Seen {
        runs: false,
        ..RUNS
    };
    assert_eq!(l.look(NOW.plus(MINUTE), GRACE, &ended), Step::Leave);
    assert_eq!(l.look(NOW.plus(STARTING), GRACE, &ended), Step::Forget);
}

#[test]
fn the_harness_finds_the_wrapper_first() {
    let shims = Shims {
        shims: "/rel/scripts/units".into(),
        records: "/r".into(),
    };
    let args = shims.given(&words("--env PATH=/a:/b --env HOME=/h"));
    assert_eq!(args[1], "PATH=/rel/scripts/units:/a:/b");
    assert!(args.contains(&"BASH_ENV=/rel/scripts/units/bash-env".into()));
    assert!(args.contains(&"DAIMON_LEASES=/r".into()));
    let none = words("--env HOME=/h");
    assert_eq!(shims.given(&none), none);
}
