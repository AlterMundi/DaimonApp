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
//! knows no leases, and its conversation may need the unit. Stopping is all: nothing is deleted, and the
//! owner gets a receipt. Only a unit that names its record is ever stopped:
//! where that cannot be told, the daily report is what shows it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Config, call, crossing, ingress};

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
    pub shims: PathBuf,
    pub records: PathBuf,
}

impl Shims {
    /// None where this release has no wrapper: units start as always.
    pub fn of(config: &Config) -> Option<Self> {
        let shims = config.unit_shims.clone().or_else(|| {
            let exe = std::env::current_exe().ok()?;
            Some(exe.parent()?.parent()?.join("scripts/units"))
        })?;
        shims.join("systemd-run").exists().then_some(Self {
            shims,
            records: records(config)?,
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
        let shims = self.shims.display();
        *path = format!("PATH={shims}:{}", &path["PATH=".len()..]);
        for (name, value) in [
            ("BASH_ENV", self.shims.join("bash-env")),
            ("DAIMON_ENTRY", exe),
            ("DAIMON_LEASES", self.records.clone()),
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
    purpose: String,
    made_at: Timestamp,
    /// How long it was asked for: what a renewal that says no time gives.
    length_ms: u64,
    expires_at: Timestamp,
    /// When the owner was told that this expiry came.
    #[serde(default)]
    told_at: Option<Timestamp>,
    /// When it was decided to stop it: decided once, also if the entry ends.
    #[serde(default)]
    stopped_at: Option<Timestamp>,
    /// The last look during a pause of everything: its time does not count.
    #[serde(default)]
    paused_at: Option<Timestamp>,
    /// The owner's entry saw an open wait for it: no other entry stops it,
    /// which cannot see whether that wait is still open.
    #[serde(default)]
    waited: bool,
    /// The unit of the owner's entry, which that entry writes: how another one
    /// knows whether it is down.
    #[serde(default)]
    entry: Option<String>,
    /// The last look since its time was over, and how much of the grace the
    /// looks saw go by.
    #[serde(default)]
    looked_at: Option<Timestamp>,
    #[serde(default)]
    grace_used_ms: u64,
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
    /// It was stopped: the owner gets the receipt.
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
    /// An open wait of a conversation here is for one of its units.
    waited: bool,
    /// Everything is paused: no time counts.
    paused: bool,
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

    fn renew(&mut self, now: Timestamp, length_ms: u64) {
        self.expires_at = now.plus(length_ms);
        self.told_at = None;
        self.looked_at = None;
        self.grace_used_ms = 0;
    }

    fn look(&mut self, now: Timestamp, grace: u64, seen: &Seen) -> Step {
        if let Some(at) = self.stopped_at {
            return match (seen.runs, seen.mine) {
                (true, mine) if mine || seen.down => Step::Stop,
                (false, true) => Step::Receipt,
                (false, false) if now >= at.plus(KEPT) => Step::Forget,
                _ => Step::Leave,
            };
        }
        if !seen.runs {
            let starting = now.0 < self.made_at.0 + STARTING;
            return if starting { Step::Leave } else { Step::Forget };
        }
        let mut changed = Step::Leave;
        if seen.mine && self.waited != seen.waited {
            self.waited = seen.waited;
            changed = Step::Keep;
        }
        // The time since the last look of a pause goes back to it, and so does
        // the last part, up to the first look after the pause.
        if let Some(since) = self.paused_at.take() {
            self.expires_at = self.expires_at.plus(now.0.saturating_sub(since.0));
            self.looked_at = self.looked_at.map(|_| now);
            changed = Step::Keep;
        }
        if seen.paused {
            self.paused_at = Some(now);
            return Step::Keep;
        }
        // A little before, as the wait may be of another entry than the owner's,
        // which would tell it for nothing.
        if seen.waited && now.plus(STEP) >= self.expires_at {
            self.renew(now, self.length_ms);
            return Step::Keep;
        }
        if now < self.expires_at || !seen.mine && (self.waited || !seen.down) {
            return changed;
        }
        if seen.mine && self.told_at.is_none() {
            self.told_at = Some(now);
            self.looked_at = Some(now);
            self.grace_used_ms = 0;
            return Step::Tell;
        }
        if let Some(last) = self.looked_at.replace(now) {
            self.grace_used_ms += now.0.saturating_sub(last.0).min(STEP);
        }
        if self.grace_used_ms < grace + if seen.mine { 0 } else { MARGIN } {
            return Step::Keep;
        }
        self.stopped_at = Some(now);
        Step::Stop
    }

    fn notice(&self, grace: u64) -> String {
        format!(
            "[core] The unit {unit} that you started ({purpose}) reached its expiry, {at}. If it is still needed, renew it: \
             `daimon-lease renew {unit} 24h` (at most 7d each time), or register_worker with unit {unit} and user_unit, which keeps it \
             while that wait is open. If nobody renews it, it is stopped in {grace}. Stopping deletes nothing. If it is not needed, \
             stop it now, or leave it.",
            unit = self.unit,
            purpose = self.purpose,
            at = time(self.expires_at),
            grace = span(grace),
        )
    }

    fn receipt(&self) -> String {
        let why = match self.told_at {
            Some(at) => format!("You were told on {} and no renewal came", time(at)),
            None => "This conversation was not being served, so nobody could be asked".into(),
        };
        format!(
            "[core] The unit {} was stopped on {}: its lease ended on {}. Purpose: {}. Owner: this conversation ({}). {why}. \
             Only the unit was stopped: its files, output and folders are where they were.",
            self.unit,
            self.stopped_at.map_or_else(String::new, time),
            time(self.expires_at),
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
    owner: &str,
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
        purpose: purpose
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect(),
        made_at: now,
        length_ms,
        expires_at: now.plus(length_ms),
        told_at: None,
        stopped_at: None,
        paused_at: None,
        waited: false,
        entry: None,
        looked_at: None,
        grace_used_ms: 0,
    };
    Some((lease, args))
}

/// `daimon-entry lease ARGS...`, for the wrapper: the record, and the
/// arguments that go first, one a line. Nothing where there is no lease.
pub(crate) fn lease_cli(args: &[String]) -> i32 {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let done = || -> Option<()> {
        let (dir, owner) = (
            PathBuf::from(env("DAIMON_LEASES")?),
            env("DAIMON_CONVERSATION")?,
        );
        let asked = asked(args)?;
        let scope = asked.scope;
        let id = format!("{:x}-{:x}", Timestamp::now().0, std::process::id());
        let file = dir.join(format!("{id}.json"));
        let want = env("DAIMON_LEASE");
        let (lease, mut out) = made(asked, &owner, want.as_deref(), &id, &file, Timestamp::now())?;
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
    let _held = held(dir, Duration::from_secs(30))?
        .ok_or("a unit is being stopped now: try again in a minute")?;
    let is = |l: &Lease| {
        l.unit == unit
            || l.unit
                .rsplit_once('.')
                .is_some_and(|(stem, _)| stem == unit)
    };
    let mine = all(dir)?
        .into_iter()
        .rev()
        .find(|(_, l)| l.owner.0 == owner && l.stopped_at.is_none() && is(l));
    let (file, mut lease) =
        mine.ok_or(format!("this conversation has no lease of {unit} to renew"))?;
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

fn read(file: &Path) -> Option<Lease> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn write(file: &Path, lease: &Lease) -> std::io::Result<()> {
    let tmp = file.with_extension("tmp");
    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(&serde_json::to_vec(lease)?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, file)
}

/// One at a time changes a record that exists. None when another had it all
/// this time.
fn held(dir: &Path, limit: Duration) -> Result<Option<std::fs::File>, String> {
    let lock = std::fs::File::create(dir.join("lock")).map_err(|e| e.to_string())?;
    let end = Instant::now() + limit;
    loop {
        match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(Some(lock)),
            Err(rustix::io::Errno::WOULDBLOCK) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(50));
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

/// The units that run and name this record: the only ones it may stop.
fn running(lease: &Lease, file: &Path) -> Result<Vec<String>, String> {
    let record = format!("file:{}", file.display());
    let mut found = Vec::new();
    for unit in lease.units() {
        let ask = ["show", "--property=ActiveState,Documentation", "--", &unit];
        let (out, done) = systemctl(&ask, Duration::from_secs(10))?;
        let of = |name: &str| out.lines().find_map(|l| l.strip_prefix(name));
        let state = of("ActiveState=").filter(|_| done);
        let state = state.ok_or_else(|| format!("no state of {unit}"))?;
        let named = of("Documentation=").is_some_and(|d| d.split(' ').any(|d| d == record));
        if named && !matches!(state, "inactive" | "failed") {
            found.push(unit);
        }
    }
    Ok(found)
}

/// Whether that unit is there and does not run. One that is not there, or of
/// which nothing is known, is not known to be down.
fn is_down(unit: &str) -> bool {
    let ask = ["show", "--property=LoadState,ActiveState", "--", unit];
    systemctl(&ask, Duration::from_secs(10)).is_ok_and(|(out, done)| {
        let has = |line: &str| out.lines().any(|l| l == line);
        done && has("LoadState=loaded")
            && (has("ActiveState=inactive") || has("ActiveState=failed"))
    })
}

/// One look at every lease of the host.
pub(crate) fn sweep(handle: &HostHandle, config: &Config) {
    let Some(Shims { records: dir, .. }) = Shims::of(config).filter(|s| s.records.is_dir()) else {
        return;
    };
    let grace = config.unit_grace_ms;
    let files = match all(&dir) {
        Ok(all) => all.into_iter().map(|(file, _)| file),
        Err(e) => return eprintln!("daimon-entry: the leases of units were not looked at: {e}"),
    };
    for file in files {
        // One that another holds, or that went meanwhile, is for the next look.
        let done = held(&dir, Duration::ZERO).and_then(|held| match held.zip(read(&file)) {
            Some((_held, lease)) => one(handle, &file, lease, grace),
            None => Ok(()),
        });
        if let Err(e) = done {
            eprintln!("daimon-entry: a unit's lease waits for the next look: {e}");
        }
    }
}

fn one(handle: &HostHandle, file: &Path, mut lease: Lease, grace: u64) -> Result<(), String> {
    let away = || "the core did not answer".to_owned();
    let runs = !running(&lease, file)?.is_empty();
    let (owner, units) = (lease.owner.clone(), lease.units());
    let (now, mut seen) = call(handle, move |core, now| {
        let seen = Seen {
            runs,
            mine: core.serves(&owner),
            down: false,
            waited: units.iter().any(|u| core.waits_for_unit(u)),
            paused: false,
        };
        (now, seen)
    })
    .ok_or_else(away)?;
    let entry = crossing::unit();
    let noted = seen.mine && lease.entry != entry;
    if noted {
        lease.entry = entry;
    }
    seen.down =
        !seen.mine && now >= lease.expires_at && lease.entry.as_deref().is_some_and(is_down);
    let step = lease.look(now, grace, &seen);
    let save = |lease: &Lease| write(file, lease).map_err(|e| e.to_string());
    // Once for each expiry, whatever is written down after it.
    let tell = |text: String, wakes: bool, what: String| {
        let (owner, key) = (
            lease.owner.clone(),
            format!("unit-lease:{}:{what}", file.display()),
        );
        call(handle, move |core: &mut Core, now| {
            core.apply_once(now, &key, |core, now| {
                if wakes {
                    core.tell_daimon(now, &owner, text)
                } else {
                    core.notify(now, ingress::home_of(&owner), text)
                }
            })
        })
        .ok_or_else(away)?
        .map_err(|e| e.to_string())
    };
    match step {
        Step::Leave if !noted => Ok(()),
        Step::Leave | Step::Keep => save(&lease),
        Step::Tell => {
            tell(lease.notice(grace), true, lease.expires_at.0.to_string())?;
            save(&lease)
        }
        Step::Stop => {
            save(&lease)?;
            // Asked again: the name may be another unit's by now.
            let units = running(&lease, file)?;
            if !units.is_empty() {
                let mut ask = vec!["stop", "--"];
                ask.extend(units.iter().map(String::as_str));
                systemctl(&ask, Duration::from_secs(120))?;
            }
            if !running(&lease, file)?.is_empty() {
                return Err(format!("{} still runs after its stop", lease.unit));
            }
            if seen.mine {
                tell(lease.receipt(), lease.told_at.is_none(), "receipt".into())?;
                let _ = std::fs::remove_file(file);
            }
            Ok(())
        }
        Step::Receipt => {
            tell(lease.receipt(), lease.told_at.is_none(), "receipt".into())?;
            std::fs::remove_file(file).map_err(|e| e.to_string())
        }
        Step::Forget => std::fs::remove_file(file).map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
#[path = "../tests/unit/units.rs"]
mod tests;
