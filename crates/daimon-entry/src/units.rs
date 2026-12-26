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
//! unit a day later unless it was renewed. Another one does so only when the
//! owner's did not, an hour after. Stopping is all: nothing is deleted, and the
//! owner gets a receipt. A unit with no record is not looked at.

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

use crate::{Config, call, ingress};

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
struct Seen {
    /// The unit runs and names this record.
    runs: bool,
    /// This entry serves the owner.
    mine: bool,
    /// An open wait of a conversation here names the unit.
    waited: bool,
    /// Everything is paused: no time counts.
    paused: bool,
}

impl Lease {
    /// Its units: what starts a service later, and the service.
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
    }

    fn look(&mut self, now: Timestamp, grace: u64, seen: &Seen) -> Step {
        if self.stopped_at.is_some() {
            return match (seen.runs, seen.mine) {
                (true, _) => Step::Stop,
                (false, true) => Step::Receipt,
                (false, false) => Step::Leave,
            };
        }
        if !seen.runs {
            let starting = now.0 < self.made_at.0 + STARTING;
            return if starting { Step::Leave } else { Step::Forget };
        }
        // The time since the last look of a pause goes back to it, and so does
        // the last part, up to the first look after the pause.
        let since = self.paused_at.take();
        if let Some(since) = since {
            let lost = now.0.saturating_sub(since.0);
            self.expires_at = self.expires_at.plus(lost);
            self.told_at = self.told_at.map(|t| t.plus(lost));
        }
        if seen.paused {
            self.paused_at = Some(now);
            return Step::Keep;
        }
        let changed = if since.is_some() {
            Step::Keep
        } else {
            Step::Leave
        };
        if now < self.expires_at {
            return changed;
        }
        if seen.waited {
            self.renew(now, self.length_ms);
            return Step::Keep;
        }
        if seen.mine && self.told_at.is_none() {
            self.told_at = Some(now);
            return Step::Tell;
        }
        let margin = if seen.mine { 0 } else { MARGIN };
        if now.0 < self.told_at.unwrap_or(self.expires_at).0 + grace + margin {
            return changed;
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

/// What this reads of the arguments of `systemd-run`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    unit: Option<String>,
    description: Option<String>,
    scope: bool,
    /// The kind of unit that starts the service later (`--on-calendar`).
    trigger: Option<&'static str>,
    program: Option<String>,
}

/// The options of `systemd-run` that have a value, which may be the next
/// argument.
const VALUED: &[&str] = &[
    "--background",
    "--description",
    "--expand-environment",
    "--gid",
    "--nice",
    "--on-active",
    "--on-boot",
    "--on-calendar",
    "--on-startup",
    "--on-unit-active",
    "--on-unit-inactive",
    "--path-property",
    "--property",
    "--service-type",
    "--setenv",
    "--slice",
    "--socket-property",
    "--timer-property",
    "--uid",
    "--unit",
    "--working-directory",
    "-E",
    "-p",
    "-u",
];

/// None for what gets no lease: a unit that is not of the user's manager here,
/// or a call that starts none.
fn asked(args: &[String]) -> Option<Asked> {
    let (mut asked, mut user) = (Asked::default(), false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, mut value) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ if arg.starts_with('-') && !arg.starts_with("--") && arg.is_char_boundary(2) => {
                let (name, value) = arg.split_at(2);
                (name, Some(value).filter(|v| !v.is_empty()))
            }
            _ => (arg.as_str(), None),
        };
        if value.is_none() && VALUED.contains(&name) {
            value = rest.next().map(String::as_str);
        }
        match name {
            "--user" => user = true,
            "--scope" => asked.scope = true,
            "--help" | "-h" | "--version" | "--system" | "--machine" | "-M" | "--host" | "-H" => {
                return None;
            }
            "--unit" | "-u" => asked.unit = value.map(Into::into),
            "--description" => asked.description = value.map(Into::into),
            "--property" | "-p" => {
                let said = value.and_then(|v| v.strip_prefix("Description="));
                asked.description = said.map(Into::into).or(asked.description);
            }
            "--path-property" => asked.trigger = Some("path"),
            "--socket-property" => asked.trigger = Some("socket"),
            _ if name.starts_with("--on-") || name == "--timer-property" => {
                asked.trigger = Some("timer");
            }
            _ if name.starts_with('-') && name != "--" => {}
            _ => {
                let after = if name == "--" { rest.next() } else { Some(arg) };
                asked.program = after.cloned();
                break;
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
            // Never its arguments: they may hold a secret.
            let program = asked.program.unwrap_or_default();
            let program = Path::new(&program)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            format!("runs {program}; no purpose was given")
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
        // from its caller; a service gets the manager's PATH, after ours.
        if !scope {
            for name in [
                "BASH_ENV",
                "DAIMON_ENTRY",
                "DAIMON_LEASES",
                "DAIMON_CONVERSATION",
            ] {
                if let Some(value) = env(name) {
                    out.push(format!("--setenv={name}={value}"));
                }
            }
            if let Some((shims, path)) = env("BASH_ENV").zip(manager_path()) {
                out.push(format!(
                    "--setenv=PATH={}:{path}",
                    Path::new(&shims).parent()?.display()
                ));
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
    let _held = held(dir)?;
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
        .filter_map(|p| {
            Some((
                p.clone(),
                serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?,
            ))
        })
        .collect();
    found.sort_by_key(|(_, l)| l.made_at);
    Ok(found)
}

fn write(file: &Path, lease: &Lease) -> std::io::Result<()> {
    let tmp = file.with_extension("tmp");
    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(&serde_json::to_vec(lease)?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, file)
}

/// One at a time changes a record that exists.
fn held(dir: &Path) -> Result<std::fs::File, String> {
    let lock = std::fs::File::create(dir.join("lock")).map_err(|e| e.to_string())?;
    flock(&lock, FlockOperation::LockExclusive).map_err(|e| e.to_string())?;
    Ok(lock)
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

/// Whether one of the units runs and names this record.
fn runs(lease: &Lease, file: &Path) -> Result<bool, String> {
    let record = format!("file:{}", file.display());
    for unit in lease.units() {
        let ask = ["show", "--property=ActiveState,Documentation", "--", &unit];
        let (out, done) = systemctl(&ask, Duration::from_secs(10))?;
        let of = |name: &str| out.lines().find_map(|l| l.strip_prefix(name));
        let state = of("ActiveState=").filter(|_| done);
        let state = state.ok_or_else(|| format!("no state of {unit}"))?;
        let named = of("Documentation=").is_some_and(|d| d.split(' ').any(|d| d == record));
        if named && !matches!(state, "inactive" | "failed") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One look at every lease of the host.
pub(crate) fn sweep(handle: &HostHandle, config: &Config) {
    let Some(Shims { records: dir, .. }) = Shims::of(config).filter(|s| s.records.is_dir()) else {
        return;
    };
    let grace = config.unit_grace_ms;
    let done = held(&dir).and_then(|_held| {
        for (file, lease) in all(&dir)? {
            if let Err(e) = one(handle, &file, lease, grace) {
                eprintln!("daimon-entry: a unit's lease waits for the next look: {e}");
            }
        }
        Ok(())
    });
    if let Err(e) = done {
        eprintln!("daimon-entry: the leases of units were not looked at: {e}");
    }
}

fn one(handle: &HostHandle, file: &Path, mut lease: Lease, grace: u64) -> Result<(), String> {
    let away = || "the core did not answer".to_owned();
    let runs = runs(&lease, file)?;
    let (owner, unit) = (lease.owner.clone(), lease.unit.clone());
    let (now, seen) = call(handle, move |core, now| {
        let seen = Seen {
            runs,
            mine: core.serves(&owner),
            waited: core.waits_for_unit(&unit),
            paused: false,
        };
        (now, seen)
    })
    .ok_or_else(away)?;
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
        Step::Leave => Ok(()),
        Step::Keep => save(&lease),
        Step::Tell => {
            tell(lease.notice(grace), true, lease.expires_at.0.to_string())?;
            save(&lease)
        }
        Step::Stop => {
            save(&lease)?;
            let units = lease.units();
            let mut ask = vec!["stop", "--"];
            ask.extend(units.iter().map(String::as_str));
            systemctl(&ask, Duration::from_secs(120))?;
            if self::runs(&lease, file)? {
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
