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

#[test]
fn it_is_told_once_and_stopped_a_day_later() {
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(l.look(NOW.plus(DAY - 1), GRACE, &RUNS), Step::Leave);
    assert_eq!(l.look(NOW.plus(DAY), GRACE, &RUNS), Step::Tell);
    assert_eq!(l.look(NOW.plus(2 * DAY - 1), GRACE, &RUNS), Step::Leave);
    assert_eq!(l.look(NOW.plus(2 * DAY), GRACE, &RUNS), Step::Stop);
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
    let at = |hours: u64| NOW.plus(DAY + hours * HOUR);
    assert_eq!(l.look(at(1), GRACE, &paused), Step::Keep);
    assert_eq!(l.look(at(50), GRACE, &paused), Step::Keep);
    assert_eq!(l.look(at(51), GRACE, &RUNS), Step::Keep);
    // One hour of the day of grace went by before the pause.
    assert_eq!(l.look(Timestamp(at(74).0 - 1), GRACE, &RUNS), Step::Leave);
    assert_eq!(l.look(at(74), GRACE, &RUNS), Step::Stop);
}

#[test]
fn another_entry_acts_only_when_the_owners_did_not() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let other = Seen {
        mine: false,
        ..RUNS
    };
    assert_eq!(l.look(NOW.plus(2 * DAY), GRACE, &other), Step::Leave);
    assert_eq!(
        l.look(NOW.plus(2 * DAY + MARGIN), GRACE, &other),
        Step::Stop
    );
    let gone = Seen {
        runs: false,
        ..other
    };
    assert_eq!(
        l.look(NOW.plus(3 * DAY), GRACE, &gone),
        Step::Leave,
        "its receipt waits"
    );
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
