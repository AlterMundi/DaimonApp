use super::*;

const NOW: Timestamp = Timestamp(1_000_000_000);
const GRACE: u64 = DAY;

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(Into::into).collect()
}

fn lease(text: &str, want: Option<&str>) -> Option<(Lease, Vec<String>)> {
    made(
        asked(&words(text))?,
        ("100:8", "100:8"),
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
    stood: 0,
    stood_look: 0,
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
    let gone = Seen {
        runs: false,
        ..RUNS
    };
    let now = NOW.plus(2 * DAY);
    // It ended by itself before anybody stopped it: no receipt says otherwise.
    assert_eq!(l.look(now, GRACE, &gone), Step::Forget);
    // An entry that ended with the stop begun goes on with it, and what it
    // finds gone it says it did not see end.
    l.stopping_at = Some(now);
    assert_eq!(l.look(now, GRACE, &RUNS), Step::Stop);
    assert_eq!(l.look(now, GRACE, &gone), Step::Receipt);
    assert!(l.receipt().contains("nobody saw"), "{}", l.receipt());
    l.stopped_at = Some(now);
    assert_eq!(l.look(now, GRACE, &gone), Step::Receipt);
    let receipt = l.receipt();
    assert!(!receipt.contains("nobody saw"), "{receipt}");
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
fn a_stop_that_was_begun_decides_nothing() {
    // It failed, or the entry ended there: what came since counts.
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(l.look(NOW.plus(DAY), GRACE, &RUNS), Step::Tell);
    assert_eq!(looks(&mut l, DAY, 2 * DAY, &RUNS), Step::Stop);
    let now = NOW.plus(2 * DAY);
    l.stopping_at = Some(now);
    let paused = Seen {
        paused: true,
        ..RUNS
    };
    assert_eq!(l.look(now, GRACE, &paused), Step::Leave);
    let waited = Seen {
        waited: true,
        ..RUNS
    };
    assert_eq!(l.look(now, GRACE, &waited), Step::Keep);
    assert_eq!((l.stopping_at, l.expires_at), (None, now.plus(DAY)));
    let gone = Seen {
        runs: false,
        ..RUNS
    };
    assert_eq!(l.look(now.plus(HOUR), GRACE, &gone), Step::Forget);
}

#[test]
fn nobody_stops_what_some_entry_waits_for() {
    let (mut l, _) = lease("--user true", None).unwrap();
    let waited = Seen {
        waited: true,
        ..RUNS
    };
    let other = Seen {
        mine: false,
        down: true,
        ..waited
    };
    assert_eq!(l.look(NOW, GRACE, &waited), Step::Leave);
    for half in 0..9 * 48 {
        let step = l.look(NOW.plus(half * HOUR / 2), GRACE, &other);
        assert!(matches!(step, Step::Leave | Step::Keep), "{step:?}");
        assert_eq!((l.ended_at, l.grace_used_ms), (None, 0));
    }
    // The owner is back, and the wait over: it has all of its time.
    let late = NOW.plus(12 * DAY);
    assert_eq!(l.look(late, GRACE, &RUNS), Step::Tell);
    assert_eq!(looks(&mut l, 12 * DAY, 13 * DAY, &RUNS), Step::Stop);
}

#[test]
fn a_wait_is_noted_before_it_is_taken_and_until_it_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let file = entry_file(dir.path(), "100:8");
    let notes = |unit: &str| noted(dir.path(), &file, unit);
    // Not where what is there cannot be read.
    assert!(!notes("a"));
    says(&file, BTreeSet::from(["a".to_owned()])).unwrap();
    assert!(notes("b.service") && notes("b.service"));
    let all = entries(dir.path()).unwrap();
    let [entry] = all.values().collect::<Vec<_>>()[..] else {
        panic!("{all:?}");
    };
    for (unit, waits) in [("a", true), ("b", true), ("c", false)] {
        let (l, _) = lease(&format!("--user --unit={unit} true"), None).unwrap();
        assert_eq!(entry.waits_for(&l), waits, "{unit}");
    }
    let (timer, _) = lease("--user --unit=b --on-calendar=yearly true", None).unwrap();
    assert!(entry.waits_for(&timer), "for the service of a timer");
    says(&file, BTreeSet::new()).unwrap();
    assert!(read::<Entry>(&file).unwrap().waits.is_empty());
    // One that cannot be read may wait for anything.
    std::fs::write(entry_file(dir.path(), "100:9"), "{").unwrap();
    assert!(entries(dir.path()).is_err());
}

/// Whoever comes first has it, whichever entries they are.
#[test]
fn a_wait_and_a_stop_of_a_unit_exclude_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let waits = entry_file(dir.path(), "100:9");
    says(&waits, BTreeSet::new()).unwrap();
    let notes = |unit: &str| noted(dir.path(), &waits, unit);
    let file = dir.path().join("a-1.json");
    let (mut l, _) = lease("--user --unit=b --on-calendar=yearly true", None).unwrap();
    write(&file, &l).unwrap();
    // The wait: no stop begins, and nothing says that one did.
    assert!(notes("b"));
    assert_eq!(commits(dir.path(), &file, &mut l, NOW), Ok(false));
    assert_eq!((l.stopping, l.stopping_at), (false, None));
    assert_eq!(read::<Lease>(&file).as_ref(), Some(&l));
    // The stop: no wait for any of its units is taken, and one for another is.
    says(&waits, BTreeSet::new()).unwrap();
    assert_eq!(commits(dir.path(), &file, &mut l, NOW), Ok(true));
    assert!(read::<Lease>(&file).unwrap().stopping);
    for unit in ["b", "b.service", "b.timer"] {
        assert!(!notes(unit), "{unit}");
    }
    assert!(read::<Entry>(&waits).unwrap().waits.is_empty());
    assert!(notes("c"));
    l.renew(NOW, HOUR);
    write(&file, &l).unwrap();
    assert!(notes("b"));
    // Neither while the other has the lock, nor where it cannot be known who
    // waits.
    says(&waits, BTreeSet::new()).unwrap();
    std::fs::write(entry_file(dir.path(), "100:7"), "{").unwrap();
    assert!(commits(dir.path(), &file, &mut l, NOW).is_err());
    assert!(!read::<Lease>(&file).unwrap().stopping);
}

/// Many of both at once: no wait is taken for a unit whose stop began.
#[test]
fn a_wait_and_a_stop_at_once_never_both_have_it() {
    for _ in 0..40 {
        let dir = tempfile::tempdir().unwrap();
        let waits = entry_file(dir.path(), "100:9");
        says(&waits, BTreeSet::new()).unwrap();
        let file = dir.path().join("a-1.json");
        let (mut l, _) = lease("--user --unit=b true", None).unwrap();
        write(&file, &l).unwrap();
        let (at, there) = (dir.path().to_owned(), waits.clone());
        let taken = std::thread::spawn(move || noted(&at, &there, "b"));
        let stops = commits(dir.path(), &file, &mut l, NOW).unwrap();
        assert_ne!(taken.join().unwrap(), stops);
    }
}

#[test]
fn only_the_very_run_that_was_looked_at_is_the_same() {
    let show = |state: &str, record: &str, run: &str, since: &str, job: &str| {
        let out = format!(
            "ActiveState={state}\nDocumentation=man:x {record}\nInvocationID={run}\nActiveEnterTimestampMonotonic={since}\n{job}"
        );
        Unit::read("b.timer", &out, "file:/r/a-1.json").unwrap()
    };
    let mine = "file:/r/a-1.json";
    let was = show("active", mine, "aa", "5", "").unwrap();
    // One that was starting got to run.
    let started = show("activating", mine, "aa", "0", "Job=7").unwrap();
    assert!(was.same(&started) && !started.stops);
    for other in [("bb", "5"), ("bb", "9"), ("", "5")] {
        let other = show("active", mine, other.0, other.1, "").unwrap();
        assert!(!was.same(&other) && !other.same(&was), "{other:?}");
    }
    // Where no run is named, the instant says it; with neither, nothing does.
    let at = |since| show("active", mine, "", since, "").unwrap();
    assert!(at("5").same(&at("5")) && !at("5").same(&at("6")));
    assert!(!at("0").same(&at("0")) && !at("").same(&at("")));
    // Of another record, or of none, or that does not run, it is none.
    assert_eq!(show("active", "file:/r/a-2.json", "aa", "5", ""), None);
    assert_eq!(show("active", "", "aa", "5", ""), None);
    assert_eq!(show("failed", mine, "aa", "5", ""), None);
    assert!(Unit::read("b.timer", "", mine).is_err());
    for (state, job) in [("deactivating", ""), ("active", "Job=7")] {
        assert!(show(state, mine, "aa", "5", job).unwrap().stops, "{state}");
    }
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

/// The rows of the pause, and what a look sees by them.
struct Pauses(tempfile::TempDir, Flag, u64);

impl Pauses {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = daimon_engine_flag::FlagStore::open(&dir.path().join("flag")).unwrap();
        Self(dir, Flag(std::sync::Mutex::new(store)), 0)
    }

    /// The person pauses everything at `from` for `ms`, or ends it.
    fn order(&mut self, from: u64, ms: Option<u64>) {
        let at = NOW.plus(from).0;
        let asks = ms.map_or(daimon_engine_flag::PauseAsk::End, |ms| {
            daimon_engine_flag::PauseAsk::Stand("100".into(), at + ms)
        });
        self.2 += 1;
        let place = (at, self.2);
        self.1
            .with(|s| s.decide_pause(place, &asks, at))
            .unwrap()
            .unwrap();
    }

    /// An entry looks then; it may be another one each time.
    fn look(&self, l: &mut Lease, at: u64, seen: &Seen) -> Step {
        let now = NOW.plus(at);
        let (stood, stood_look, paused) = stood(&self.1, l, now).unwrap();
        let seen = Seen {
            paused,
            stood,
            stood_look,
            ..*seen
        };
        l.look(now, GRACE, &seen)
    }
}

const OTHER: Seen = Seen {
    runs: true,
    mine: false,
    down: true,
    waited: false,
    paused: false,
    stood: 0,
    stood_look: 0,
};

#[test]
fn no_time_counts_while_everything_is_paused() {
    let quarter = HOUR / 4;
    // Whole between two looks, ended early, replaced, or seen by nobody at
    // all: its time is no part of the lease, for whoever looks.
    for seen in [RUNS, OTHER] {
        let mut all = Pauses::new();
        all.order(HOUR + MINUTE, Some(quarter));
        all.order(3 * HOUR, Some(2 * HOUR));
        all.order(4 * HOUR, Some(HOUR / 2));
        all.order(4 * HOUR + quarter, None);
        let stood = quarter + HOUR + quarter;
        let (mut l, _) = lease("--user true", None).unwrap();
        assert_eq!(all.look(&mut l, DAY + stood - 1, &seen), Step::Leave);
        let first = all.look(&mut l, DAY + stood, &seen);
        assert_eq!(first, if seen.mine { Step::Tell } else { Step::Keep });
        // It is told the hour at which its time was over, with them.
        assert_eq!(l.ended_at, Some(NOW.plus(DAY + stood)));
        assert_eq!(l.expires_at, NOW.plus(DAY));
    }
}

#[test]
fn a_pause_in_the_grace_stops_nothing_and_takes_none_of_it() {
    for (seen, grace) in [(RUNS, GRACE), (OTHER, GRACE + MARGIN)] {
        let mut all = Pauses::new();
        let (mut l, _) = lease("--user true", None).unwrap();
        all.look(&mut l, DAY, &seen);
        // Two of a quarter of an hour in each half hour that nobody looks at,
        // for ten hours; and one that stands when the time would be over.
        for n in 0..20 {
            let from = DAY + n * HOUR / 2;
            all.order(from + 5 * MINUTE, Some(6 * MINUTE));
            all.order(from + 15 * MINUTE, Some(9 * MINUTE));
            let step = all.look(&mut l, from + HOUR / 2, &seen);
            assert_eq!(step, Step::Keep, "{n}");
        }
        assert_eq!(l.grace_used_ms, 20 * 15 * MINUTE);
        let mut at = DAY + 10 * HOUR;
        while l.grace_used_ms + HOUR / 2 < grace {
            at += HOUR / 2;
            assert_eq!(all.look(&mut l, at, &seen), Step::Keep);
        }
        all.order(at + MINUTE, Some(3 * HOUR));
        // The entry that looks starts again meanwhile: what is written is all.
        let mut l: Lease = serde_json::from_slice(&serde_json::to_vec(&l).unwrap()).unwrap();
        for half in 1..=6 {
            let step = all.look(&mut l, at + half * HOUR / 2, &seen);
            assert_eq!(step, Step::Leave, "it stands");
        }
        let end = at + MINUTE + 3 * HOUR;
        assert_eq!(all.look(&mut l, end + 28 * MINUTE, &seen), Step::Keep);
        assert_eq!(all.look(&mut l, end + 29 * MINUTE, &seen), Step::Stop);
    }
}

/// The person's order counts from the moment it is written, when no time of it
/// went by yet; and not for one that they took out of it.
#[test]
fn nothing_is_told_or_stopped_as_a_pause_begins() {
    for grace_used in [None, Some(GRACE)] {
        let mut all = Pauses::new();
        let (mut l, _) = lease("--user true", None).unwrap();
        if let Some(used) = grace_used {
            let at = NOW.plus(DAY);
            (l.ended_at, l.told_at, l.looked_at) = (Some(at), Some(at), Some(at));
            l.grace_used_ms = used;
        }
        let at = DAY + HOUR;
        all.order(at, Some(HOUR));
        assert_eq!(all.look(&mut l.clone(), at, &RUNS), Step::Leave);
        assert_eq!(all.look(&mut l.clone(), at + 1, &RUNS), Step::Leave);
        let key = ConversationKey::new(l.entry.as_str());
        let lifted = (daimon_engine_flag::PauseState::Lifted, "");
        let now = NOW.plus(at).0;
        let lift = |s: &mut daimon_engine_flag::FlagStore| {
            let id = s.pause()?.unwrap().id;
            s.answer_pause(&id, &key, lifted, now)
        };
        all.1.with(lift).unwrap().unwrap();
        let goes_on = grace_used.map_or(Step::Tell, |_| Step::Stop);
        assert_eq!(all.look(&mut l, at, &RUNS), goes_on);
    }
}

#[test]
fn what_cannot_be_known_of_the_pause_keeps_the_lease_as_it_is() {
    let all = Pauses::new();
    let (l, _) = lease("--user true", None).unwrap();
    let path = all.0.path().join("flag");
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch("ALTER TABLE pauses RENAME TO gone")
        .unwrap();
    assert!(stood(&all.1, &l, NOW.plus(9 * DAY)).is_err());
}

#[test]
fn another_entry_acts_only_when_the_owners_did_not() {
    let (mut l, _) = lease("--user true", None).unwrap();
    assert_eq!(looks(&mut l, DAY, 2 * DAY, &OTHER), Step::Keep);
    let at = 2 * DAY + MARGIN;
    assert_eq!(l.look(NOW.plus(at), GRACE, &OTHER), Step::Stop);
    l.stopped_at = Some(NOW.plus(at));
    let gone = Seen {
        runs: false,
        ..OTHER
    };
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
        dir: "/rel/scripts/units".into(),
        records: "/r".into(),
        entry: "100:8".into(),
    };
    let args = shims.given(&words("--env PATH=/a:/b --env HOME=/h"));
    assert_eq!(args[1], "PATH=/rel/scripts/units:/a:/b");
    assert!(args.contains(&"BASH_ENV=/rel/scripts/units/bash-env".into()));
    assert!(args.contains(&"DAIMON_LEASES=/r".into()));
    assert!(args.contains(&"DAIMON_LEASE_ENTRY=100:8".into()));
    let none = words("--env HOME=/h");
    assert_eq!(shims.given(&none), none);
}
