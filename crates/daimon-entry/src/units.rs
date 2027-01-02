//! The units a daimon starts (docs/process-leases.md): each user unit that a
//! harness process of a Topic starts with `systemd-run` has an owner, a
//! purpose and an expiry.
//!
//! The harness finds `scripts/units/systemd-run` of this release before the
//! real one ([`Shims`]). It asks `daimon-entry lease ARGS...` ([`lease_cli`])
//! for the arguments that go before its own, which writes one record: a JSON
//! file in the directory every entry of the host shares. The unit names it
//! (`Documentation=file:RECORD`), so a unit that only has the name is never
//! taken for it.
//!
//! The entry of the owner looks at its records now and then ([`sweep`]) and
//! tells it once that a unit's time is over. No entry stops a unit: that is
//! for its owner or a person, with `daimon-lease stop` ([`stop`]).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_engine_flag::ConversationKey;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Config, Flag, call};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// How long a unit has when its launcher does not say.
const USUAL: u64 = DAY;
/// The longest, each time.
const LONGEST: u64 = 7 * DAY;
/// A record whose unit is not there yet may be of one that is starting.
const STARTING: u64 = 5 * MINUTE;
/// Where the harness finds the wrapper, and where the records are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shims {
    pub dir: PathBuf,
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
            dir: shims,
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
        let shims = self.dir.display();
        *path = format!("PATH={shims}:{}", &path["PATH=".len()..]);
        for (name, value) in [
            ("BASH_ENV", self.dir.join("bash-env")),
            ("DAIMON_ENTRY", exe),
            ("DAIMON_LEASES", self.records.clone()),
        ] {
            args.extend(["--env".into(), format!("{name}={}", value.display())]);
        }
        args
    }
}

fn records(config: &Config) -> Option<PathBuf> {
    config.unit_leases.clone().or_else(usual_records)
}

fn usual_records() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let state = state.or_else(|| Some(Path::new(&std::env::var_os("HOME")?).join(".local/state")));
    Some(state?.join("daimon-lease"))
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
    /// Since when it has that time, and until when, but for the time that
    /// everything stood paused since then.
    began_at: Timestamp,
    expires_at: Timestamp,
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

    fn is(&self, unit: &str) -> bool {
        let stem = self.unit.rsplit_once('.').map(|(stem, _)| stem);
        self.unit == unit || stem == Some(unit)
    }

    fn notice(&self, over: Timestamp) -> String {
        format!(
            "[core] The unit {unit} that you started on {since} ({purpose}) reached its expiry on {over}, and it goes on: nobody stops it for you. \
             If it is still needed, renew it: `daimon-lease renew {unit} 24h` (at most 7d each time). If it is not, stop it: `daimon-lease stop {unit}`. \
             You are not told again of this expiry, and the unit stays in the report of the host until one of the two.",
            unit = self.unit,
            since = time(self.made_at),
            purpose = self.purpose,
            over = time(over),
        )
    }
}

fn time(at: Timestamp) -> String {
    let full = at.rfc3339();
    full.get(..16).map_or(full.clone(), |s| format!("{s} UTC"))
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
    /// It says `ExecSearchPath`, which is the PATH of its unit too.
    search_path: bool,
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
                    asked.search_path |= value.is_some_and(|v| v.starts_with("ExecSearchPath="));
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
/// caller's own. What the record takes from the caller: the unit's name and
/// description as they are, and the file name of the program.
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
    // systemd would write any other file in its own way, or cut it in two: its
    // unit would be taken for one that names another.
    let known = file.to_str()?.chars().all(|c| c == '/' || plain(c));
    if named.is_empty() || !named.chars().all(plain) || !known {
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
            // `TOKEN=a/b` or an address in the place of a program is none, so
            // all of it is looked at before its last part.
            let path = |c: char| c.is_ascii_alphanumeric() || "/-_.@+".contains(c);
            let program = asked.program.filter(|p| p.chars().all(path));
            let program = program.unwrap_or_default();
            match Path::new(&program).file_name().and_then(|n| n.to_str()) {
                Some(name) => format!("runs {name}; no purpose was given"),
                None => "no purpose was given".into(),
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
        began_at: now,
        expires_at: now.plus(length_ms),
    };
    Some((lease, args))
}

/// `daimon-entry lease ARGS...`, for the wrapper: the record, and the
/// arguments that go first, one a line. Nothing where there is no lease.
pub(crate) fn lease_cli(args: &[String]) -> i32 {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let done = || -> Option<()> {
        let dir = PathBuf::from(env("DAIMON_LEASES")?);
        let owner = env("DAIMON_CONVERSATION")?;
        let asked = asked(args)?;
        let (scope, search_path) = (asked.scope, asked.search_path);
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
            // Its own PATH comes later and wins, but for this one.
            if let Some((shims, path)) = env("BASH_ENV").zip(manager_path())
                && !search_path
            {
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
    let (out, _) = ask("systemctl", &["show-environment"], Duration::from_secs(2)).ok()?;
    let path = out.lines().find_map(|l| l.strip_prefix("PATH="))?;
    (!path.starts_with(['$', '"'])).then(|| path.to_owned())
}

/// `daimon-entry leases list | renew UNIT [LENGTH] | stop UNIT`, for the daimon
/// and for a person of the host, who is no conversation.
pub(crate) fn cli(args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let given = std::env::var_os("DAIMON_LEASES").map(PathBuf::from);
    let dir = given.or_else(usual_records).unwrap_or_default();
    let owner = std::env::var("DAIMON_CONVERSATION").ok();
    let owner = owner.as_deref().filter(|o| !o.is_empty());
    let done = match args.as_slice() {
        ["list"] => files(&dir).map(|files| {
            let each = files.iter().filter_map(|file| match read(file) {
                Ok(lease) => Some(json!(lease)),
                Err(_) if gone(file) => None,
                Err(e) => Some(json!({ "unreadable": e })),
            });
            json!(each.collect::<Vec<_>>())
        }),
        ["renew", unit, length @ ..] if length.len() < 2 => {
            renew(&dir, owner, unit, length.first().copied())
        }
        ["stop", unit] => stop(&dir, owner, unit),
        _ => Err(
            "usage: daimon-lease list | renew UNIT [LENGTH, as 45m, 8h or 3d; at most 7d] | stop UNIT".into(),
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

/// The lease of that name whose unit runs: a start that failed, as one with a
/// name that was taken, leaves a record too. Of that owner, or of any for a
/// person.
fn of_one_that_runs(
    dir: &Path,
    owner: Option<&str>,
    unit: &str,
) -> Result<(PathBuf, Lease), String> {
    let (mut found, mut unread) = (Vec::new(), String::new());
    for file in files(dir)? {
        let lease = match read(&file) {
            Ok(lease) => Some(lease),
            Err(_) if gone(&file) => None,
            Err(e) => {
                unread = format!("; {e}");
                None
            }
        };
        let theirs = |l: &Lease| l.is(unit) && owner.is_none_or(|o| l.owner.0 == o);
        if let Some(lease) = lease.filter(theirs)
            && runs(&lease, &file)?
        {
            found.push((file, lease));
        }
    }
    let one = found.pop();
    if found.is_empty() {
        let whose = owner.map_or("there is", |_| "this conversation has");
        return one.ok_or_else(|| format!("{whose} no lease of a unit {unit} that runs{unread}"));
    }
    Err(format!(
        "several units are called {unit}: give the whole name, as {unit}.service"
    ))
}

fn renew(
    dir: &Path,
    owner: Option<&str>,
    unit: &str,
    want: Option<&str>,
) -> Result<serde_json::Value, String> {
    let (file, mut lease) = of_one_that_runs(dir, owner, unit)?;
    lease.length_ms = want
        .map_or(Some(lease.length_ms), length)
        .ok_or("give the time as 45m, 8h or 3d")?;
    lease.began_at = Timestamp::now();
    lease.expires_at = lease.began_at.plus(lease.length_ms);
    write(&file, &lease).map_err(|e| e.to_string())?;
    Ok(json!({ "unit": lease.unit, "expires": time(lease.expires_at) }))
}

/// Ends the runs that name the record, and no other: the manager looks each up
/// by its own id, not by the name, which another may have taken meanwhile.
fn stop(dir: &Path, owner: Option<&str>, unit: &str) -> Result<serde_json::Value, String> {
    let (file, lease) = of_one_that_runs(dir, owner, unit)?;
    let mut stopped = Vec::new();
    for name in lease.units() {
        let Some(run) = run_of(&name, &file)? else {
            continue;
        };
        // An object path escapes a digit at its start.
        let digit = run.starts_with(|c: char| c.is_ascii_digit());
        let path = format!(
            "/org/freedesktop/systemd1/unit/{}{run}",
            if digit { "_3" } else { "" }
        );
        let (systemd, method) = ("org.freedesktop.systemd1", "org.freedesktop.systemd1.Unit");
        let call = ["call", systemd, &path, method, "Stop", "s", "replace"];
        let (_, taken) = ask("busctl", &call, Duration::from_secs(30))?;
        let end = Instant::now() + Duration::from_secs(120);
        while run_of(&name, &file)?.as_ref() == Some(&run) {
            if !taken || Instant::now() > end {
                let why = if taken {
                    "two minutes after its stop"
                } else {
                    "systemd refused its stop"
                };
                return Err(format!("{name} still runs: {why}"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if taken {
            stopped.push(name);
        }
    }
    if stopped.is_empty() {
        return Err(format!("{unit} had ended by itself"));
    }
    let _ = std::fs::remove_file(&file);
    Ok(json!({ "stopped": stopped, "kept": "its files, output and folders" }))
}

/// The records, or why not all of them are known.
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let why = |e: std::io::Error| format!("{}: {e}", dir.display());
    let files = std::fs::read_dir(dir).map_err(why)?;
    let files: Result<Vec<_>, _> = files.map(|f| f.map(|f| f.path())).collect();
    let mut files = files.map_err(why)?;
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    Ok(files)
}

/// Known not to be there: a record goes when its unit ended.
fn gone(file: &Path) -> bool {
    matches!(file.try_exists(), Ok(false))
}

fn read(file: &Path) -> Result<Lease, String> {
    let why = |e: String| format!("{} cannot be read: {e}", file.display());
    let said = std::fs::read(file).map_err(|e| why(e.to_string()))?;
    // An object, as `reaper_health` (scripts/live_probes.py) reads it: the two
    // take and refuse the same (Z14 of tests/core_routes/unit_leases.py).
    let object: serde_json::Map<_, _> =
        serde_json::from_slice(&said).map_err(|e| why(e.to_string()))?;
    serde_json::from_value(object.into()).map_err(|e| why(e.to_string()))
}

fn write(file: &Path, lease: &Lease) -> std::io::Result<()> {
    let tmp = file.with_extension("tmp");
    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(&serde_json::to_vec(lease)?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, file)
}

/// `systemctl` or `busctl`, of the user's manager: its output, and whether it
/// succeeded.
pub(crate) fn ask(program: &str, args: &[&str], limit: Duration) -> Result<(String, bool), String> {
    let mut child = Command::new(program)
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let end = Instant::now() + limit;
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} {} took longer than {limit:?}", args[0]));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.success(),
    ))
}

/// Which run of that unit goes on and names this record; none where it does
/// not run, or is another's. `--all`: also what is empty is said.
fn run_of(unit: &str, file: &Path) -> Result<Option<String>, String> {
    let what = "--property=ActiveState,Documentation,InvocationID";
    let (out, done) = ask(
        "systemctl",
        &["show", "--all", what, "--", unit],
        Duration::from_secs(10),
    )?;
    let out = Some(out).filter(|_| done);
    let out = out.ok_or_else(|| format!("no state of {unit}"))?;
    run_said(unit, &out, &format!("file:{}", file.display()))
}

/// The same, from what `systemctl show` says. Only an answer with the three
/// says that it is none: what is not said is not known.
fn run_said(unit: &str, out: &str, record: &str) -> Result<Option<String>, String> {
    let of = |name: &'static str| {
        let value = |l: &'_ str| Some(l.strip_prefix(name)?.strip_prefix('=')?.to_owned());
        out.lines().find_map(value).ok_or(name)
    };
    let said = || {
        Ok((
            of("ActiveState")?,
            of("Documentation")?,
            of("InvocationID")?,
        ))
    };
    let unsaid = |name| format!("systemd does not say the {name} of {unit}");
    let (state, named, run) = said().map_err(unsaid)?;
    if state.is_empty() {
        return Err(unsaid("ActiveState"));
    }
    if matches!(&*state, "inactive" | "failed") || !named.split(' ').any(|d| d == record) {
        return Ok(None);
    }
    if run.is_empty() {
        return Err(unsaid("InvocationID"));
    }
    Ok(Some(run))
}

fn runs(lease: &Lease, file: &Path) -> Result<bool, String> {
    for unit in lease.units() {
        if run_of(&unit, file)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One look at the records of what this entry serves.
pub(crate) fn sweep(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some(Shims { records, .. }) = Shims::of(config) else {
        return;
    };
    if gone(&records) {
        return;
    }
    let key = ConversationKey::new(&config.conversation.id);
    let one = |file: &Path| -> Result<(), String> {
        let lease = read(file)?;
        let owner = lease.owner.clone();
        if call(handle, move |core, _| core.serves_conversation(&owner)) != Some(true) {
            return Ok(());
        }
        let now = Timestamp::now();
        if !runs(&lease, file)? {
            // It ended; or it is about to start.
            return if now < lease.made_at.plus(STARTING) {
                Ok(())
            } else {
                std::fs::remove_file(file).map_err(|e| e.to_string())
            };
        }
        let Some(over) = over(flag, &key, &lease, now)? else {
            return Ok(());
        };
        // Once for each time that it was given.
        let key = format!("unit-lease:{}:{}", file.display(), lease.began_at.0);
        let told = call(handle, move |core: &mut Core, now| {
            core.apply_once(now, &key, |core, now| {
                core.tell_daimon(now, &lease.owner, lease.notice(over))
            })
        });
        told.map_or(Ok(()), |told| told.map(|_| ()).map_err(|e| e.to_string()))
    };
    match files(&records) {
        Ok(files) => files.iter().for_each(|file| {
            if let Err(e) = one(file) {
                eprintln!("daimon-entry: a unit's lease waits for the next look: {e}");
            }
        }),
        Err(e) => eprintln!("daimon-entry: the leases of units were not looked at: {e}"),
    }
}

/// When the time of a lease was over, if it is: the time that the person had
/// everything paused is no part of it.
fn over(
    flag: &Flag,
    key: &ConversationKey,
    lease: &Lease,
    now: Timestamp,
) -> Result<Option<Timestamp>, String> {
    let stood = flag
        .with(|store| store.paused_ms(key, lease.began_at.0, now.0))
        .ok_or("the flag store is poisoned")?
        .map_err(|e| format!("the pause of everything: {e}"))?;
    Ok(Some(lease.expires_at.plus(stood)).filter(|over| now >= *over))
}

#[cfg(test)]
#[path = "../tests/unit/units.rs"]
mod tests;
