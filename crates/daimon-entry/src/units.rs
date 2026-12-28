//! The units a daimon starts (docs/process-leases.md): each user unit that a
//! harness process of a Topic starts with `systemd-run` has an owner, a
//! purpose and an expiry, and none goes on past it unless somebody renews it.
//!
//! The harness finds `scripts/units/systemd-run` of this release before the
//! real one ([`Shims`]). It asks `daimon-entry lease ARGS...` ([`lease_cli`])
//! for the arguments that go before its own, which writes one record: a JSON
//! file in the directory every entry of the host shares. The unit names it
//! (`Documentation=file:RECORD`), so a unit that only has the name is never
//! taken for it.
//!
//! Each entry looks at the records now and then ([`sweep`]). The one that
//! serves the owner tells it once when a unit's time is over, and stops the
//! unit a day later unless it was renewed. Another one does so only while the
//! owner's is down, an hour after: one that runs may be of a release that
//! knows no leases, and its conversation may need the unit. Beside the leases
//! each entry says which unit it runs in and what it waits for ([`Entry`]).
//! No time counts while the person has everything paused, by the rows of the
//! pause, whoever looked meanwhile. Stopping is all: nothing is deleted, and the
//! owner gets a receipt. Only a unit that names its record is ever stopped:
//! where that cannot be told, the daily report is what shows it.
//!
//! A wait for a unit and its stop exclude each other in every entry of the
//! host: [`noted`] and [`commits`] are the two sides of one lock, which is held
//! for what is read and written on disk and for nothing else. The core takes
//! it; a look, which asks the core and `systemctl`, holds another ([`held`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_engine_flag::ConversationKey;
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Config, Flag, call, crossing, ingress};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// How long a unit has when its launcher does not say.
const USUAL: u64 = DAY;
/// The longest, each time.
const LONGEST: u64 = 7 * DAY;
/// How long after the owner's own entry another one acts.
const MARGIN: u64 = HOUR;
/// A record whose unit is not there yet may be of one that is starting.
const STARTING: u64 = 5 * MINUTE;
/// The most of the grace that one look can find gone by: a time when no entry
/// looked, or a clock that jumped, stops nothing by itself.
const STEP: u64 = HOUR;
/// How long a receipt waits for an owner that does not come back.
const KEPT: u64 = 30 * DAY;

/// Where the harness finds the wrapper, and where the records are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shims {
    pub dir: PathBuf,
    pub records: PathBuf,
    /// The conversation of this entry.
    pub entry: String,
}

impl Shims {
    /// None where this release has no wrapper: units start as always.
    pub fn of(config: &Config) -> Option<Self> {
        let shims = config.unit_shims.clone().or_else(|| {
            let exe = std::env::current_exe().ok()?;
            Some(exe.parent()?.parent()?.join("scripts/units"))
        })?;
        shims.join("systemd-run").exists().then_some(Self {
            dir: shims,
            records: records(config)?,
            entry: config.conversation.id.clone(),
        })
    }

    /// The adapter's arguments with the wrapper's folder first in the PATH of
    /// its harness, and what the wrapper needs. With no PATH there, nothing.
    pub fn given(&self, args: &[String]) -> Vec<String> {
        let mut args = args.to_vec();
        let Some(path) = args.iter_mut().rev().find(|a| a.starts_with("PATH=")) else {
            return args;
        };
        let Some(exe) = std::env::current_exe().ok() else {
            return args;
        };
        let shims = self.dir.display();
        *path = format!("PATH={shims}:{}", &path["PATH=".len()..]);
        for (name, value) in [
            ("BASH_ENV", self.dir.join("bash-env")),
            ("DAIMON_ENTRY", exe),
            ("DAIMON_LEASES", self.records.clone()),
            ("DAIMON_LEASE_ENTRY", self.entry.clone().into()),
        ] {
            args.extend(["--env".into(), format!("{name}={}", value.display())]);
        }
        args
    }
}

fn records(config: &Config) -> Option<PathBuf> {
    config.unit_leases.clone().or_else(|| {
        let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        let state =
            state.or_else(|| Some(Path::new(&std::env::var_os("HOME")?).join(".local/state")));
        Some(state?.join("daimon-lease"))
    })
}

/// One unit's lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Lease {
    unit: String,
    owner: ConversationId,
    /// The conversation of the entry that serves the owner.
    entry: ConversationId,
    purpose: String,
    made_at: Timestamp,
    /// How long it was asked for: what a renewal that says no time gives.
    length_ms: u64,
    /// Since when it has that time, and until when, but for the time that
    /// everything stood paused since then.
    began_at: Timestamp,
    expires_at: Timestamp,
    /// When its time was over, pauses and all. It is not under way again.
    #[serde(default)]
    ended_at: Option<Timestamp>,
    /// When the owner was told that.
    #[serde(default)]
    told_at: Option<Timestamp>,
    /// The last look since its time was over, and how much of the grace the
    /// looks saw go by.
    #[serde(default)]
    looked_at: Option<Timestamp>,
    #[serde(default)]
    grace_used_ms: u64,
    /// When a stop of it was last begun. It decides nothing: each look asks
    /// anew whether it may be stopped.
    #[serde(default)]
    stopping_at: Option<Timestamp>,
    /// Its stop goes on: no wait for one of its units is taken. One that an
    /// entry left so is over once a look sees no stop of it under way.
    #[serde(default)]
    stopping: bool,
    /// When its stop was seen to end it.
    #[serde(default)]
    stopped_at: Option<Timestamp>,
}

/// What an entry says of itself to the others: a file for each conversation,
/// that only its entry writes, before it serves anything and at each look.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// The unit it runs in, and which run of it: with a later one that wrote
    /// nothing, of a release that does not, nobody knows what it waited for.
    unit: Option<String>,
    run: Option<String>,
    /// The units that its open waits are for, each since before it was taken.
    waits: BTreeSet<String>,
}

impl Entry {
    fn waits_for(&self, lease: &Lease) -> bool {
        self.waits.iter().any(|unit| lease.is_of(unit))
    }
}

/// What a look at one lease leads to.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Nothing now.
    Leave,
    /// The record changed.
    Keep,
    /// The owner is told that the time is over.
    Tell,
    Stop,
    /// It is gone after a stop: the owner gets the receipt.
    Receipt,
    /// Its unit ended by itself.
    Forget,
}

/// What a look sees besides the record.
#[allow(clippy::struct_excessive_bools)]
struct Seen {
    /// The unit runs and names this record.
    runs: bool,
    /// This entry serves the owner.
    mine: bool,
    /// The owner's entry is down, for sure.
    down: bool,
    /// An open wait of some conversation of the host is for one of its units.
    waited: bool,
    /// The person has everything paused now.
    paused: bool,
    /// How long that was so since the lease began, and since the last look.
    stood: u64,
    stood_look: u64,
}

impl Lease {
    /// The names its units may have: what starts a service later, and the
    /// service. The service may be one that was there before.
    fn units(&self) -> Vec<String> {
        let mut units = vec![self.unit.clone()];
        if let Some((stem, "timer" | "path" | "socket")) = self.unit.rsplit_once('.') {
            units.push(format!("{stem}.service"));
        }
        units
    }

    /// Whether a wait that names this unit is for one of its units.
    fn is_of(&self, unit: &str) -> bool {
        let names = |u: String| u == unit || u.strip_suffix(".service") == Some(unit);
        self.units().into_iter().any(names)
    }

    fn renew(&mut self, now: Timestamp, length_ms: u64) {
        *self = Self {
            began_at: now,
            expires_at: now.plus(length_ms),
            ended_at: None,
            told_at: None,
            looked_at: None,
            grace_used_ms: 0,
            stopping_at: None,
            stopping: false,
            stopped_at: None,
            ..self.clone()
        };
    }

    /// Its unit is not there.
    fn gone(&self, now: Timestamp, mine: bool) -> Step {
        match self.stopped_at.or(self.stopping_at) {
            Some(_) if mine => Step::Receipt,
            Some(at) if now < at.plus(KEPT) => Step::Leave,
            None if now < self.made_at.plus(STARTING) => Step::Leave,
            _ => Step::Forget,
        }
    }

    fn look(&mut self, now: Timestamp, grace: u64, seen: &Seen) -> Step {
        if !seen.runs {
            return self.gone(now, seen.mine);
        }
        if seen.paused {
            return Step::Leave;
        }
        let over = self.expires_at.plus(seen.stood);
        // A little before, so that nobody is told for nothing.
        if seen.waited && now.plus(STEP) >= over {
            self.renew(now, self.length_ms);
            return Step::Keep;
        }
        if self.ended_at.is_none() && now < over || !seen.mine && !seen.down {
            return Step::Leave;
        }
        self.ended_at.get_or_insert(over);
        if seen.mine && self.told_at.is_none() {
            self.told_at = Some(now);
            self.looked_at = Some(now);
            self.grace_used_ms = 0;
            return Step::Tell;
        }
        if let Some(last) = self.looked_at.replace(now) {
            let gone_by = now.0.saturating_sub(last.0);
            self.grace_used_ms += gone_by.saturating_sub(seen.stood_look).min(STEP);
        }
        if self.grace_used_ms < grace + if seen.mine { 0 } else { MARGIN } {
            return Step::Keep;
        }
        Step::Stop
    }

    /// When its time was over.
    fn over(&self) -> String {
        time(self.ended_at.unwrap_or(self.expires_at))
    }

    fn notice(&self, grace: u64) -> String {
        format!(
            "[core] The unit {unit} that you started ({purpose}) reached its expiry, {at}. If it is still needed, renew it: \
             `daimon-lease renew {unit} 24h` (at most 7d each time), or register_worker with unit {unit} and user_unit, which keeps it \
             while that wait is open. If nobody renews it, it is stopped in {grace}. Stopping deletes nothing. If it is not needed, \
             stop it now, or leave it.",
            unit = self.unit,
            purpose = self.purpose,
            at = self.over(),
            grace = span(grace),
        )
    }

    fn receipt(&self) -> String {
        let why = match self.told_at {
            Some(at) => format!("You were told on {} and no renewal came", time(at)),
            None => "This conversation was not being served, so nobody could be asked".into(),
        };
        let end = match (self.stopped_at, self.stopping_at) {
            (None, Some(at)) => format!(
                "does not run any more. Its stop began on {}, and nobody saw whether that is what ended it",
                time(at)
            ),
            (at, _) => format!("was stopped on {}", at.map_or_else(String::new, time)),
        };
        format!(
            "[core] The unit {} {end}: its lease ended on {}. Purpose: {}. Owner: this conversation ({}). {why}. \
             Its files, output and folders are where they were.",
            self.unit,
            self.over(),
            self.purpose,
            self.owner.0,
        )
    }
}

fn time(at: Timestamp) -> String {
    let full = at.rfc3339();
    full.get(..16).map_or(full.clone(), |s| format!("{s} UTC"))
}

fn span(ms: u64) -> String {
    match ms {
        ms if ms >= HOUR => format!("{} h", ms / HOUR),
        ms => format!("{} s", ms / 1000),
    }
}

/// `90s`, `45m`, `8h`, `3d`: no more than the longest.
fn length(text: &str) -> Option<u64> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let each = match unit {
        "s" => 1000,
        "m" => MINUTE,
        "h" => HOUR,
        "d" => DAY,
        _ => return None,
    };
    let ms = number.parse::<u64>().ok()?.checked_mul(each)?;
    (ms > 0).then_some(ms.min(LONGEST))
}

/// What this reads of the arguments of `systemd-run`: of their values, only
/// the names and the description. Any other may be a secret.
#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    unit: Option<String>,
    description: Option<String>,
    scope: bool,
    /// The kind of unit that starts the service later (`--on-calendar`).
    trigger: Option<&'static str>,
    program: Option<String>,
}

/// The options of `systemd-run`, with their letter, and whether each has a
/// value, which may be the next argument.
const OPTIONS: &[(&str, char, bool)] = &[
    ("background", ' ', true),
    ("collect", 'G', false),
    ("description", ' ', true),
    ("expand-environment", ' ', true),
    ("gid", ' ', true),
    ("ignore-failure", ' ', false),
    ("json", ' ', true),
    ("nice", ' ', true),
    ("no-ask-password", ' ', false),
    ("no-block", ' ', false),
    ("on-active", ' ', true),
    ("on-boot", ' ', true),
    ("on-calendar", ' ', true),
    ("on-clock-change", ' ', false),
    ("on-startup", ' ', true),
    ("on-timezone-change", ' ', false),
    ("on-unit-active", ' ', true),
    ("on-unit-inactive", ' ', true),
    ("path-property", ' ', true),
    ("pipe", 'P', false),
    ("property", 'p', true),
    ("pty", 't', false),
    ("quiet", 'q', false),
    ("remain-after-exit", 'r', false),
    ("same-dir", 'd', false),
    ("scope", ' ', false),
    ("send-sighup", ' ', false),
    ("service-type", ' ', true),
    ("setenv", 'E', true),
    ("shell", 'S', false),
    ("slice", ' ', true),
    ("slice-inherit", ' ', false),
    ("socket-property", ' ', true),
    ("timer-property", ' ', true),
    ("uid", ' ', true),
    ("unit", 'u', true),
    ("user", ' ', false),
    ("wait", ' ', false),
    ("working-directory", ' ', true),
];

/// The options of one argument, as `-Gu` has two, each with whether it has a
/// value; and the value that is there of the last.
type Options<'a> = (Vec<(&'static str, bool)>, Option<&'a str>);

/// None for one that is not in the list.
fn options(arg: &str) -> Option<Options<'_>> {
    if let Some(long) = arg.strip_prefix("--") {
        let (name, value) = long
            .split_once('=')
            .map_or((long, None), |(n, v)| (n, Some(v)));
        // As getopt: a part of a name is enough when it is of one alone.
        let like = || OPTIONS.iter().filter(|(n, ..)| n.starts_with(name));
        let exact = OPTIONS.iter().find(|(n, ..)| *n == name);
        let only = like().next().filter(|_| like().count() == 1);
        let &(name, _, valued) = exact.or(only)?;
        return (valued || value.is_none()).then(|| (vec![(name, valued)], value));
    }
    let mut found = Vec::new();
    let mut letters = arg.strip_prefix('-')?.chars();
    while let Some(letter) = letters.next() {
        let &(name, _, valued) = OPTIONS
            .iter()
            .find(|(_, l, _)| *l == letter && l.is_alphabetic())?;
        found.push((name, valued));
        if valued {
            return Some((found, Some(letters.as_str()).filter(|v| !v.is_empty())));
        }
    }
    Some((found, None))
}

/// None for what gets no lease: a unit that is not of the user's manager here,
/// a call that starts none, or one that this cannot read whole.
fn asked(args: &[String]) -> Option<Asked> {
    let (mut asked, mut user) = (Asked::default(), false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" || arg == "-" || !arg.starts_with('-') {
            asked.program = if arg == "--" { rest.next() } else { Some(arg) }.cloned();
            break;
        }
        let (found, mut value) = options(arg)?;
        for (name, valued) in found {
            if valued && value.is_none() {
                value = Some(rest.next()?);
            }
            match name {
                "user" => user = true,
                "scope" => asked.scope = true,
                "unit" => asked.unit = value.map(Into::into),
                "description" => asked.description = value.map(Into::into),
                "property" => {
                    let said = value.and_then(|v| v.strip_prefix("Description="));
                    asked.description = said.map(Into::into).or(asked.description);
                }
                "path-property" => asked.trigger = Some("path"),
                "socket-property" => asked.trigger = Some("socket"),
                "timer-property" => asked.trigger = Some("timer"),
                _ if name.starts_with("on-") => asked.trigger = Some("timer"),
                _ => {}
            }
        }
    }
    user.then_some(asked)
}

/// The record of a unit about to start, and the arguments that go before the
/// caller's own.
fn made(
    asked: Asked,
    (owner, entry): (&str, &str),
    want: Option<&str>,
    id: &str,
    file: &Path,
    now: Timestamp,
) -> Option<(Lease, Vec<String>)> {
    let kind = asked
        .trigger
        .unwrap_or(if asked.scope { "scope" } else { "service" });
    let mut args = Vec::new();
    let named = asked.unit.unwrap_or_else(|| {
        let name = format!("daimon-{id}");
        args.push(format!("--unit={name}"));
        name
    });
    let plain = |c: char| c.is_ascii_alphanumeric() || ":-_.@".contains(c);
    if named.is_empty() || !named.chars().all(plain) {
        return None;
    }
    // `--unit=x.service` with a timer gives x.timer: the kind says which.
    let stem = [".service", ".scope", ".timer", ".path", ".socket"]
        .iter()
        .find_map(|s| named.strip_suffix(s))
        .unwrap_or(&named);
    let purpose = asked
        .description
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| {
            let program = asked.program.unwrap_or_default();
            let name = Path::new(&program).file_name().unwrap_or_default();
            let name = name.to_string_lossy();
            // `TOKEN=x` in the place of a program is none.
            if name.is_empty() || !name.chars().all(plain) {
                "no purpose was given".into()
            } else {
                format!("runs {name}; no purpose was given")
            }
        });
    let length_ms = want.and_then(length).unwrap_or(USUAL);
    let record = format!("Documentation=file:{}", file.display());
    if let Some(trigger) = asked.trigger {
        args.push(format!("--{trigger}-property={record}"));
    }
    args.push(format!("--property={record}"));
    let lease = Lease {
        unit: format!("{stem}.{kind}"),
        owner: ConversationId::new(owner),
        entry: ConversationId::new(entry),
        purpose: purpose
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect(),
        made_at: now,
        length_ms,
        began_at: now,
        expires_at: now.plus(length_ms),
        ended_at: None,
        told_at: None,
        looked_at: None,
        grace_used_ms: 0,
        stopping_at: None,
        stopping: false,
        stopped_at: None,
    };
    Some((lease, args))
}

/// `daimon-entry lease ARGS...`, for the wrapper: the record, and the
/// arguments that go first, one a line. Nothing where there is no lease.
pub(crate) fn lease_cli(args: &[String]) -> i32 {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let done = || -> Option<()> {
        let (dir, owner, entry) = (
            PathBuf::from(env("DAIMON_LEASES")?),
            env("DAIMON_CONVERSATION")?,
            env("DAIMON_LEASE_ENTRY")?,
        );
        let asked = asked(args)?;
        let scope = asked.scope;
        let id = format!("{:x}-{:x}", Timestamp::now().0, std::process::id());
        let file = dir.join(format!("{id}.json"));
        let want = env("DAIMON_LEASE");
        let whose = (owner.as_str(), entry.as_str());
        let (lease, mut out) = made(asked, whose, want.as_deref(), &id, &file, Timestamp::now())?;
        // What the unit starts has the same owner. A scope has all of this
        // from its caller; a service gets the manager's PATH, after ours. As
        // properties, which come before the caller's: those win.
        if !scope {
            let mut give = |name: &str, value: &str| {
                let value = value.replace('\\', "\\\\").replace('"', "\\\"");
                out.push(format!("--property=Environment=\"{name}={value}\""));
            };
            for name in [
                "BASH_ENV",
                "DAIMON_ENTRY",
                "DAIMON_LEASES",
                "DAIMON_CONVERSATION",
                "DAIMON_LEASE_ENTRY",
            ] {
                if let Some(value) = env(name) {
                    give(name, &value);
                }
            }
            if let Some((shims, path)) = env("BASH_ENV").zip(manager_path()) {
                let shims = Path::new(&shims).parent()?.display();
                give("PATH", &format!("{shims}:{path}"));
            }
        }
        if out.iter().any(|a| a.contains('\n')) {
            return None;
        }
        std::fs::create_dir_all(&dir).ok()?;
        write(&file, &lease).ok()?;
        println!("{}", out.join("\n"));
        Some(())
    };
    i32::from(done().is_none())
}

fn manager_path() -> Option<String> {
    let (out, _) = systemctl(&["show-environment"], Duration::from_secs(2)).ok()?;
    let path = out.lines().find_map(|l| l.strip_prefix("PATH="))?;
    (!path.starts_with('$')).then(|| path.to_owned())
}

/// `daimon-entry leases list | renew UNIT [LENGTH]`, for the daimon.
pub(crate) fn cli(args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let dir = std::env::var_os("DAIMON_LEASES").map(PathBuf::from);
    let owner = std::env::var("DAIMON_CONVERSATION").unwrap_or_default();
    let done = match (dir, args.as_slice()) {
        (None, _) => Err("there are no leases here (DAIMON_LEASES)".to_owned()),
        (Some(dir), ["list"]) => {
            all(&dir).map(|all| json!(all.into_iter().map(|(_, l)| l).collect::<Vec<_>>()))
        }
        (Some(dir), ["renew", unit, length @ ..]) if length.len() < 2 => {
            renew(&dir, &owner, unit, length.first().copied())
        }
        _ => Err(
            "usage: daimon-lease list | renew UNIT [LENGTH, as 45m, 8h or 3d; at most 7d]".into(),
        ),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            0
        }
        Err(e) => {
            eprintln!("daimon-lease: {e}");
            1
        }
    }
}

fn renew(
    dir: &Path,
    owner: &str,
    unit: &str,
    want: Option<&str>,
) -> Result<serde_json::Value, String> {
    let _held = held(dir, LOOKS, Duration::from_secs(30))?
        .ok_or("a unit is being stopped now: try again in a minute")?;
    let is = |l: &Lease| {
        l.unit == unit
            || l.unit
                .rsplit_once('.')
                .is_some_and(|(stem, _)| stem == unit)
    };
    // The one that runs: a start that failed, as one with a name that was
    // taken, leaves a record too.
    let mut found = None;
    for (file, lease) in all(dir)?.into_iter().rev() {
        if lease.owner.0 != owner || !is(&lease) {
            continue;
        }
        let units = running(&lease, &file)?;
        if lease.stopping && units.iter().any(|u| u.stops) {
            return Err(format!("{unit} is being stopped now"));
        }
        if !units.is_empty() {
            found = Some((file, lease));
            break;
        }
    }
    let (file, mut lease) = found.ok_or(format!(
        "this conversation has no lease of a unit {unit} that runs"
    ))?;
    let ms = want
        .map_or(Some(lease.length_ms), length)
        .ok_or("give the time as 45m, 8h or 3d")?;
    lease.renew(Timestamp::now(), ms);
    write(&file, &lease).map_err(|e| e.to_string())?;
    Ok(json!({ "unit": lease.unit, "expires": time(lease.expires_at) }))
}

/// Every record, the oldest first. One that cannot be read is left alone.
fn all(dir: &Path) -> Result<Vec<(PathBuf, Lease)>, String> {
    let files = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut found: Vec<(PathBuf, Lease)> = files
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| read(&p).map(|l| (p, l)))
        .collect();
    found.sort_by_key(|(_, l)| l.made_at);
    Ok(found)
}

fn read<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn write(file: &Path, lease: &impl Serialize) -> std::io::Result<()> {
    let tmp = file.with_extension("tmp");
    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(&serde_json::to_vec(lease)?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, file)
}

/// Who holds this looks at a record, and changes it.
const LOOKS: &str = "lock";
/// Who holds this takes a wait or begins a stop. After the other, never before.
const WAITS: &str = "waits.lock";
/// The longest that a wait or a stop waits for it: it is held for some files.
const FILES: Duration = Duration::from_secs(5);

/// One at a time has that lock. None when another had it all this time.
fn held(dir: &Path, lock: &str, limit: Duration) -> Result<Option<std::fs::File>, String> {
    let lock = std::fs::File::create(dir.join(lock)).map_err(|e| e.to_string())?;
    let end = Instant::now() + limit;
    loop {
        match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(Some(lock)),
            Err(rustix::io::Errno::WOULDBLOCK) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// `systemctl --user ARGS`: its output, and whether it succeeded.
fn systemctl(args: &[&str], limit: Duration) -> Result<(String, bool), String> {
    let mut child = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("systemctl: {e}"))?;
    let end = Instant::now() + limit;
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("systemctl {} took longer than {limit:?}", args[0]));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.success(),
    ))
}

/// A unit that runs and names the record of a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    name: String,
    /// Which run of that name it is.
    run: String,
    since: String,
    /// Its stop, or another change of it, goes on.
    stops: bool,
}

impl Unit {
    /// From what `systemctl show` says; none where it does not run, or is
    /// another's.
    fn read(name: &str, out: &str, record: &str) -> Result<Option<Self>, String> {
        let of = |name: &str| {
            out.lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
        };
        let state = of("ActiveState").ok_or_else(|| format!("no state of {name}"))?;
        let named = of("Documentation").is_some_and(|d| d.split(' ').any(|d| d == record));
        if !named || matches!(state, "inactive" | "failed") {
            return Ok(None);
        }
        let known = |name| {
            of(name)
                .filter(|v| *v != "0")
                .unwrap_or_default()
                .to_owned()
        };
        Ok(Some(Self {
            name: name.into(),
            run: known("InvocationID"),
            since: known("ActiveEnterTimestampMonotonic"),
            // The job of one that is starting may be its own start, which
            // lasts as long as a program that runs once.
            stops: state == "deactivating" || state == "active" && !known("Job").is_empty(),
        }))
    }

    /// Whether both are one run of one unit. Where neither says which run it
    /// is, the instant since when it is active says it.
    fn same(&self, other: &Self) -> bool {
        let instant = self.run.is_empty() && other.run.is_empty();
        let of = |u: &Self| if instant { &u.since } else { &u.run }.clone();
        self.name == other.name && of(self) == of(other) && !of(self).is_empty()
    }
}

/// One of the units of a lease, now.
fn shown(unit: &str, file: &Path) -> Result<Option<Unit>, String> {
    let what =
        "--property=ActiveState,Documentation,InvocationID,ActiveEnterTimestampMonotonic,Job";
    let (out, done) = systemctl(&["show", what, "--", unit], Duration::from_secs(10))?;
    let out = Some(out).filter(|_| done);
    let out = out.ok_or_else(|| format!("no state of {unit}"))?;
    Unit::read(unit, &out, &format!("file:{}", file.display()))
}

/// The units that run and name this record: the only ones it may stop.
fn running(lease: &Lease, file: &Path) -> Result<Vec<Unit>, String> {
    let units = lease.units();
    let shown = units.iter().map(|unit| shown(unit, file));
    Ok(shown
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

impl Entry {
    /// Whether it ended for sure, and this is its last word. One whose unit is
    /// not there, or of which nothing is known, is not known to be down.
    fn is_down(&self) -> bool {
        let Some((unit, run)) = self.unit.as_ref().zip(self.run.as_ref()) else {
            return false;
        };
        let what = "--property=LoadState,ActiveState,InvocationID";
        systemctl(&["show", what, "--", unit], Duration::from_secs(10)).is_ok_and(|(out, done)| {
            let has = |line: &str| out.lines().any(|l| l == line);
            done && has("LoadState=loaded")
                && has(&format!("InvocationID={run}"))
                && (has("ActiveState=inactive") || has("ActiveState=failed"))
        })
    }
}

/// Where the entry of that conversation says it.
fn entry_file(dir: &Path, conversation: &str) -> PathBuf {
    let name = conversation.replace([':', '/'], "_");
    dir.join("entries").join(format!("{name}.json"))
}

/// This entry says what it runs in and waits for.
fn says(file: &Path, waits: BTreeSet<String>) -> std::io::Result<()> {
    let run = std::env::var("INVOCATION_ID").ok();
    let unit = crossing::unit();
    let entry = Entry { unit, run, waits };
    if read(file).as_ref() == Some(&entry) {
        return Ok(());
    }
    file.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    write(file, &entry)
}

/// Another unit is about to be waited for: noted before that wait is taken. Not
/// where its stop goes on, nor where either cannot be known.
fn noted(dir: &Path, file: &Path, unit: &str) -> bool {
    let done = || -> Result<(), String> {
        let _held = held(dir, WAITS, FILES)?.ok_or("another entry has the leases")?;
        if let Some((_, lease)) = (all(dir)?.iter()).find(|(_, l)| l.stopping && l.is_of(unit)) {
            return Err(format!("the stop of {} goes on", lease.unit));
        }
        let mut entry: Entry = read(file).ok_or("what this entry says cannot be read")?;
        if entry.waits.insert(unit.to_owned()) {
            write(file, &entry).map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    done()
        .inspect_err(|e| eprintln!("daimon-entry: no wait for {unit}: {e}"))
        .is_ok()
}

/// The stop of a unit begins, unless somebody waits for it: false. From here no
/// wait for it is taken.
fn commits(dir: &Path, file: &Path, lease: &mut Lease, now: Timestamp) -> Result<bool, String> {
    let _held = held(dir, WAITS, FILES)?.ok_or("another entry has the waits")?;
    if entries(dir)?.values().any(|e| e.waits_for(lease)) {
        return Ok(false);
    }
    lease.stopping_at = Some(now);
    lease.stopping = true;
    write(file, lease).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Before the core is served: what it waits for is known to the entries that
/// look at the leases, from before it takes any wait until that is over.
pub(crate) fn before_serving(core: &mut Core, config: &Config) {
    let Some(Shims { records, entry, .. }) = Shims::of(config) else {
        return;
    };
    let file = entry_file(&records, &entry);
    if let Err(e) = says(&file, core.awaited_units()) {
        eprintln!("daimon-entry: what is waited for was not noted beside the leases: {e}");
    }
    core.before_unit_wait(Box::new(move |unit| noted(&records, &file, unit)));
}

/// Who looks.
struct Looker<'a> {
    handle: &'a HostHandle,
    flag: &'a Flag,
    dir: &'a Path,
    grace: u64,
}

const AWAY: &str = "the core did not answer";

/// One look at every lease of the host.
pub(crate) fn sweep(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some(Shims { records, entry, .. }) = Shims::of(config).filter(|s| s.records.is_dir())
    else {
        return;
    };
    let file = entry_file(&records, &entry);
    // In the core's thread, as each wait that it takes.
    let said = call(handle, move |core, _| says(&file, core.awaited_units()));
    let said = said.map(|said| said.map_err(|e| e.to_string()));
    let looker = Looker {
        handle,
        flag,
        dir: &records,
        grace: config.unit_grace_ms,
    };
    let all = said
        .unwrap_or(Err(AWAY.into()))
        .and_then(|()| all(&records));
    let files = match all {
        Ok(all) => all.into_iter().map(|(file, _)| file),
        Err(e) => return eprintln!("daimon-entry: the leases of units were not looked at: {e}"),
    };
    for file in files {
        // One that another holds, or that went meanwhile, is for the next look.
        let done =
            held(&records, LOOKS, Duration::ZERO).and_then(|held| match held.zip(read(&file)) {
                Some((_held, lease)) => looker.one(&file, lease),
                None => Ok(()),
            });
        if let Err(e) = done {
            eprintln!("daimon-entry: a unit's lease waits for the next look: {e}");
        }
    }
}

/// The entries of the host by their file. One that cannot be read may wait for
/// anything.
fn entries(dir: &Path) -> Result<BTreeMap<PathBuf, Entry>, String> {
    let dir = dir.join("entries");
    let files = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let files = files.map(|f| f.map(|f| f.path()).map_err(|e| e.to_string()));
    files
        .filter(|f| (f.as_ref()).map_or(true, |f| f.extension().is_some_and(|e| e == "json")))
        .map(|f| f.and_then(|f| Ok((f.clone(), read(&f).ok_or(format!("{}", f.display()))?))))
        .collect()
}

/// How long everything stood paused for the owner of a lease until now: since
/// it began and since the last look; and whether it does now.
fn stood(flag: &Flag, lease: &Lease, now: Timestamp) -> Result<(u64, u64, bool), String> {
    let key = ConversationKey::new(lease.entry.as_str());
    let read = |store: &mut daimon_engine_flag::FlagStore| {
        let since = |from: u64| store.paused_ms(&key, from, now.0);
        let all = since(lease.began_at.0)?;
        let look = lease.looked_at.map_or(Ok(0), |at| since(at.0))?;
        Ok((all, look, store.pause_holds(&key, now.0)?))
    };
    let read = flag.with(read).ok_or("the flag store is poisoned")?;
    read.map_err(|e: daimon_engine_flag::FlagError| format!("the pause of everything: {e}"))
}

impl Looker<'_> {
    /// What there is to see of a lease now, and the units of it that run.
    fn sees(&self, file: &Path, lease: &Lease) -> Result<(Timestamp, Seen, Vec<Unit>), String> {
        let owner = lease.owner.clone();
        let mine =
            call(self.handle, move |core, _| core.serves_conversation(&owner)).ok_or(AWAY)?;
        let entries = entries(self.dir)?;
        let owns = entries.get(&entry_file(self.dir, lease.entry.as_str()));
        let late = lease.ended_at.is_some() || Timestamp::now() >= lease.expires_at;
        let down = !mine && late && owns.is_some_and(Entry::is_down);
        let running = running(lease, file)?;
        let now = Timestamp::now();
        let (stood, stood_look, paused) = stood(self.flag, lease, now)?;
        let seen = Seen {
            runs: !running.is_empty(),
            mine,
            down,
            waited: entries.values().any(|e| e.waits_for(lease)),
            paused,
            stood,
            stood_look,
        };
        Ok((now, seen, running))
    }

    fn one(&self, file: &Path, mut lease: Lease) -> Result<(), String> {
        let (now, seen, units) = self.sees(file, &lease)?;
        let save = |lease: &Lease| write(file, lease).map_err(|e| e.to_string());
        if lease.stopping {
            // Whoever began it left it: this look has the lock.
            if units.iter().any(|u| u.stops) {
                return Ok(());
            }
            lease.stopping = false;
            save(&lease)?;
        }
        match lease.look(now, self.grace, &seen) {
            Step::Leave => Ok(()),
            Step::Keep => save(&lease),
            Step::Tell => {
                // Once for each time that it was given.
                let what = lease.began_at.0.to_string();
                self.tell(file, &lease, lease.notice(self.grace), true, &what)?;
                save(&lease)
            }
            Step::Stop => {
                save(&lease)?;
                self.stop(file, lease)
            }
            Step::Receipt => self.receipt(file, &lease),
            Step::Forget => std::fs::remove_file(file).map_err(|e| e.to_string()),
        }
    }

    fn stop(&self, file: &Path, mut lease: Lease) -> Result<(), String> {
        // All of it asked again: a wait or a pause may have come, and the name
        // may be another unit's by now.
        let (now, seen, units) = self.sees(file, &lease)?;
        if lease.clone().look(now, self.grace, &seen) != Step::Stop {
            return Ok(());
        }
        let save = |lease: &Lease| write(file, lease).map_err(|e| e.to_string());
        let before = lease.clone();
        if !commits(self.dir, file, &mut lease, now)? {
            lease.renew(now, lease.length_ms);
            return save(&lease);
        }
        let (mut asked, mut done, mut why) = (false, true, None);
        for unit in units {
            match self.still(file, &lease, &unit) {
                Ok(()) => {
                    asked = true;
                    // Nothing comes between that look and this.
                    done &= systemctl(&["stop", "--", &unit.name], Duration::from_secs(120))?.1;
                }
                Err(e) => why = Some(format!("{} was not stopped: {e}", unit.name)),
            }
        }
        if !asked {
            save(&before)?;
            return why.map_or(Ok(()), Err);
        }
        let left = running(&lease, file)?;
        lease.stopping = left.iter().any(|u| u.stops);
        if left.is_empty() && done {
            lease.stopped_at = Some(Timestamp::now());
        }
        save(&lease)?;
        if !left.is_empty() {
            let why = why.unwrap_or_else(|| "it still runs after its stop".into());
            return Err(format!("{}: {why}", lease.unit));
        }
        if !done {
            return Err(format!("{} is gone, and its stop failed", lease.unit));
        }
        if seen.mine {
            self.receipt(file, &lease)?;
        }
        Ok(())
    }

    /// Whether this unit may be stopped at this moment: nothing is paused, and
    /// it is the very run that was looked at. What was seen of it before the
    /// others were asked, or stopped, is not enough.
    fn still(&self, file: &Path, lease: &Lease, unit: &Unit) -> Result<(), String> {
        if stood(self.flag, lease, Timestamp::now())?.2 {
            return Err("everything is paused".into());
        }
        match shown(&unit.name, file)? {
            Some(now) if now.same(unit) && !now.stops => Ok(()),
            _ => Err("it is not the run that was looked at".into()),
        }
    }

    fn receipt(&self, file: &Path, lease: &Lease) -> Result<(), String> {
        let wakes = lease.told_at.is_none();
        self.tell(file, lease, lease.receipt(), wakes, "receipt")?;
        std::fs::remove_file(file).map_err(|e| e.to_string())
    }

    /// Says it to the owner once, whatever is written down after it.
    fn tell(
        &self,
        file: &Path,
        lease: &Lease,
        text: String,
        wakes: bool,
        what: &str,
    ) -> Result<(), String> {
        let key = format!("unit-lease:{}:{what}", file.display());
        let owner = lease.owner.clone();
        call(self.handle, move |core: &mut Core, now| {
            core.apply_once(now, &key, |core, now| {
                if wakes {
                    core.tell_daimon(now, &owner, text)
                } else {
                    core.notify(now, ingress::home_of(&owner), text)
                }
            })
        })
        .ok_or(AWAY)?
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
#[path = "../tests/unit/units.rs"]
mod tests;
