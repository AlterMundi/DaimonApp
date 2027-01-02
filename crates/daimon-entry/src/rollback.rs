//! `daimon-entry rollback-check <config.json>` (#1844): whether an entry of a
//! earlier release may take this conversation over, checked at rest with
//! this entry stopped. That entry would hand a kept file to the harness as is
//! (and fail on one over 50 MB), cannot read the receipts of a file that was
//! kept or is being written down, gives up a document it finds downloaded
//! with no receipt yet (only the journal names it then), and refuses the new
//! settings, and has no operation for a durable publication hold (#1829).
//! What blocks is read from a private copy of the core store, without outputs.
//! What cannot be inspected is an error, never a pass. Exit 0 when nothing blocks.
//!
//! It is no read-only probe. Where nothing blocks and the earlier entry needs
//! something of the requests of projects, it opens the core itself, whose
//! recovery after a crash is written as at any start, before and apart from
//! what is then left for that entry in one transaction ([`check`]). Whoever
//! asks only to tell it adds `--look`, which writes nothing.
//!
//! Between two releases that `current` may name ([`STATE`] 1 or later) the
//! question has two halves, asked by `scripts/topic/start-topic` with the
//! entry stopped: whether the next one reads this conversation, which it
//! tries itself (`takes-over`), and whether the one that wrote it left what
//! the next one would read wrong without an error (`rollback-check --for N`,
//! N being what the next one says of itself). No launcher opens an earlier one
//! without a yes to the last: so what is left for it is written here.

use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use daimon_core::ids::{Order, Timestamp};
use daimon_core::model::{ConsultationState, Phase};
use daimon_core::{Core, CoreError, Store};
use serde_json::{Value, json};

use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use crate::ingress::{Item, item};
use crate::{Config, alert_store, core_config, media, pause};

/// Settings of this release that an earlier entry refuses.
const NEW_SETTINGS: [&str; 14] = [
    "max_file_bytes",
    "incoming_max_bytes",
    "adapters",
    // The body's base context (#1871, #1873).
    "body_orientation",
    "doctrine",
    "dmk_writer",
    "display_name",
    "embodiment_label",
    "labels_registry",
    "human_identity",
    "coordinates",
    "arbiter",
    "direction",
    // A topic that opened by itself (#1778).
    "opened_by_itself",
];

/// What this release leaves in a conversation that an earlier one reads wrong
/// without an error. A change that adds to it takes the next number, and its
/// blocker in [`check`] counts for the ones below that number:
/// 1. every blocker of [`check`] that names no number;
/// 2. the pause of everything (#1831), which it does not know: it would go on;
/// 3. the conversations kept for projects (#1784), whose open work it does not
///    see;
/// 4. a memory binding that DMK v4 converted (#2022): it refuses that schema,
///    and its sessions would go on with no memory and no word of it;
/// 5. a being that is only in the app (`app_home`, #2129): it does not serve
///    one. The number is the only word on it: what an earlier entry says of
///    such a configuration depends on the order of its settings;
/// 6. what a microphone heard (#2189): it would take what waits as any module's
///    message, past its limit, and lose where it was heard. What waits is set
///    aside ([`leave`]); what a turn has is a blocker, and so is any open
///    request made on that, anywhere on this host.
///
/// The first release that writes a message or a delivery of a client that the
/// core does not name (`Surface::Client`, #1787) takes the next number: one from
/// before that surface does not open a record that has it.
pub(crate) const STATE: u32 = HEARD;
/// The first number whose release reads the pause.
pub(crate) const PAUSES: u32 = 2;
/// The first number whose release serves the conversations kept for projects.
pub(crate) const PROJECTS: u32 = 3;
/// The first number whose release reads the memory bindings of DMK v4.
const MEMORIES: u32 = 4;
/// The first number whose release serves a being that is only in the app.
/// `scripts/topic/releases.py` has it too.
pub(crate) const APP_HOME: u32 = 5;
/// The first number whose release knows what a microphone heard.
pub(crate) const HEARD: u32 = daimon_engine_flag::READS_HEARD;
/// How the blocker of a pause begins.
const PAUSED: &str = "everything is paused until ";
/// Ends every other blocker that is over by itself: with one, the entry that
/// was kept from leaving goes on, and leaves once nothing is open (crossing.rs).
/// It is in the reason that `start-topic` of whatever release records.
pub(crate) const GOES_BACK_BY_ITSELF: &str = "it goes back by itself once nothing of that is open";

pub(crate) fn cli(args: &[String]) -> i32 {
    let (args, only_looks) = match args {
        [rest @ .., last] if last == "--look" => (rest, true),
        _ => (args, false),
    };
    let (path, reads) = match args {
        [path] => (path, 0),
        [path, flag, n] if flag == "--for" && n.parse::<u32>().is_ok() => {
            (path, n.parse().unwrap_or(0))
        }
        _ => {
            eprintln!("usage: daimon-entry rollback-check <config.json> [--for N] [--look]");
            return 2;
        }
    };
    if reads >= STATE {
        println!("{}", json!({ "ok": true, "blockers": [] }));
        return 0;
    }
    let path = Path::new(path);
    // What is told besides is of the store and the alerts: a release that
    // serves projects is asked of the memory alone, which needs neither.
    let told = || match reads {
        PROJECTS.. => Ok(Vec::new()),
        _ => notes(path),
    };
    let found = check(path, reads, only_looks).and_then(|f| Ok((f, told()?)));
    match found {
        Ok((Found { blockers, until }, notes)) => {
            let ok = blockers.is_empty();
            let mut said = json!({ "ok": ok, "blockers": blockers });
            if let Some(until) = until {
                said["until"] = json!(until.0);
            }
            if !notes.is_empty() {
                said["notes"] = json!(notes);
            }
            println!("{said}");
            i32::from(!ok)
        }
        Err(e) => {
            println!("{}", json!({ "ok": false, "error": e }));
            1
        }
    }
}

/// `daimon-entry takes-over CONFIG`: whether this release serves the
/// conversation as its files are now. It starts nothing and writes nothing
/// there: the store is opened in a private copy, also while its entry runs.
pub(crate) fn takes_over_cli(args: &[String]) -> i32 {
    let [path] = args else {
        eprintln!("usage: daimon-entry takes-over <config.json>");
        return 2;
    };
    let read = takes_over(Path::new(path));
    println!("{}", answer(&read));
    i32::from(read.is_err())
}

/// What `takes-over` says. Only with `incompatible` is it a no. Without it the
/// release could not look (`scripts/topic/releases.py`). `heard` is that it
/// keeps where something was heard, also when a conversation goes back from it
/// (#2189); `door` and `notice`, that it knows what the person writes in their app
/// and what a module tells them (#1787): each is taken only where every release
/// says so.
fn answer(read: &Result<(), Unfit>) -> Value {
    let mut said = json!({ "ok": read.is_ok(), "state": STATE, "heard": true, "door": true, "notice": true, "error": null });
    if let Err(unfit) = read {
        said["error"] = json!(unfit.why());
        said["incompatible"] = json!(matches!(unfit, Unfit::Proved(_)));
    }
    said
}

/// Why a conversation is not known to be one that this release serves.
#[derive(Debug, PartialEq, Eq)]
enum Unfit {
    /// It was read, and this release does not take what is there: asking
    /// again gives the same.
    Proved(String),
    /// It could not be looked at (a busy store, a failed copy, a file that is
    /// not read). Every error is one of these unless it is proved.
    Unseen(String),
}

impl Unfit {
    fn why(&self) -> &str {
        let (Self::Proved(why) | Self::Unseen(why)) = self;
        why
    }
}

impl From<String> for Unfit {
    fn from(why: String) -> Self {
        Self::Unseen(why)
    }
}

impl From<CoreError> for Unfit {
    fn from(e: CoreError) -> Self {
        match &e {
            CoreError::Store(why) => Self::Unseen(format!("{e}: {why}")),
            _ => Self::Unseen(e.to_string()),
        }
    }
}

impl From<Unfit> for String {
    fn from(unfit: Unfit) -> Self {
        let (Unfit::Proved(why) | Unfit::Unseen(why)) = unfit;
        why
    }
}

/// A document of the Topic, read. One that is not a whole JSON document may be
/// cut, or be written now: it proves nothing, whatever its start says. Only
/// what is whole and is not of this form is a no.
fn document<T: serde::de::DeserializeOwned>(what: &str, body: &[u8]) -> Result<T, Unfit> {
    let why = |e: serde_json::Error| format!("{what}: {e}");
    serde_json::from_slice::<serde::de::IgnoredAny>(body).map_err(why)?;
    serde_json::from_slice(body).map_err(|e| Unfit::Proved(why(e)))
}

/// The files of the release that a text of the Topic names, as `{release}/X`,
/// and that this release does not have. An error where that is not known.
fn missing(text: &str, release: &Path) -> Result<Vec<String>, String> {
    let named = text.split(daimon_core::release::RELEASE).skip(1);
    let end = |c: char| c.is_whitespace() || "\"\\,:;'".contains(c);
    let files = named.filter_map(|t| t.strip_prefix('/')?.split(end).next());
    let mut lost = Vec::new();
    for file in files.filter(|f| !f.is_empty()) {
        let at = release.join(file);
        if !(at.try_exists()).map_err(|e| format!("{}: {e}", at.display()))? {
            lost.push(file.to_string());
        }
    }
    Ok(lost)
}

/// The configuration, as [`Config::read`] reads it, or why not.
fn read_config(path: &Path) -> Result<Config, Unfit> {
    let body = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let body = daimon_core::release::resolved(body)?;
    document("bad config", &body)
}

/// What was chosen in the conversation, which a later release may have
/// written with what this one does not know.
fn chosen_reads(config: &Config) -> Result<(), Unfit> {
    let path = config.dir.join("settings.json");
    match std::fs::read(&path) {
        Ok(body) => {
            document::<crate::settings::Chosen>(&format!("settings {}", path.display()), &body)
                .map(drop)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Unfit::Unseen(format!("settings {}: {e}", path.display()))),
    }
}

fn takes_over(path: &Path) -> Result<(), Unfit> {
    let config = read_config(path)?;
    chosen_reads(&config)?;
    // One whose file is lost is asked again: it opens once that is back.
    keeps_project(&config, &crate::project::Settings::beside(path)?)?;
    let settings = std::sync::Arc::new(crate::settings::Settings::open(&config.dir)?);
    let launcher = crate::EntryLauncher::of(&config, &settings).map_err(Unfit::Proved)?;
    let release = daimon_core::release::dir();
    let release = release.ok_or_else(|| "this program is of no release".to_string())?;
    let lists = launcher
        .adapters
        .values()
        .filter_map(|a| a.mcp_servers.as_deref());
    for file in lists.chain([path]) {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        document::<serde::de::IgnoredAny>(&file.display().to_string(), text.as_bytes())?;
        if let Some(lost) = missing(&text, &release)?.first() {
            let file = file.display();
            return Err(Unfit::Proved(format!(
                "{file} names {lost}, which it does not have"
            )));
        }
    }
    for (harness, adapter) in &launcher.adapters {
        let program = adapter.program.display();
        match std::fs::metadata(&adapter.program) {
            Ok(m) if m.is_file() => {}
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(Unfit::Unseen(format!("{program}: {e}")));
            }
            _ => {
                return Err(Unfit::Proved(format!("no adapter of {harness}: {program}")));
            }
        }
    }
    launcher.check()?;
    config.check_home().map_err(Unfit::Proved)?;
    if let Some(file) = &config.relay_secret {
        media::secret(file)?;
    }
    crate::operator::control_secret(&config)?;
    if let Some(role) = &config.role {
        role.duties()?;
    }
    crate::body::check(&config)?;
    crate::seed_text(&config)?;
    alert_store::load(&config)?;
    let bound = core_view(&config, &[])?.bound;
    match bound.filter(|h| !launcher.adapters.contains_key(h)) {
        Some(h) => Err(Unfit::Proved(format!(
            "the conversation is on {h}, which is not configured"
        ))),
        None => Ok(()),
    }
}

/// The same, of `core`.
const NEW_CORE_SETTINGS: [&str; 3] = [
    "wait_background_grace_ms",
    "failure_trials_ms",
    "open_requests_limit",
];

/// The settings of this release in a configuration, which an earlier entry
/// refuses: each one a blocker.
fn refused_settings(raw: &Value) -> Vec<String> {
    // Where it is set there is nothing to remove, and `check` says it.
    let no_home = raw.get("app_home").filter(|home| home.is_null());
    let core = |k: &&str| raw.get("core").is_some_and(|c| c.get(*k).is_some());
    (NEW_SETTINGS.iter())
        .filter(|k| raw.get(**k).is_some())
        .map(|key| (*key).to_string())
        .chain((NEW_CORE_SETTINGS.iter().filter(|k| core(k))).map(|key| format!("core.{key}")))
        .map(|key| remove(&key))
        .chain(no_home.map(|_| remove("app_home")))
        .collect()
}

fn remove(key: &str) -> String {
    format!("remove `{key}` from the configuration")
}

fn configuration(path: &Path) -> Result<(Value, Config), String> {
    let body = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw = serde_json::from_slice(&body).map_err(|e| format!("bad config: {e}"))?;
    Ok((raw, Config::read(path)?))
}

/// What does not block, and is to be known: the alerts still owed that an
/// entry from before `alerts-later.json` does not deliver, and a goal that
/// one from before the rule of a cut step leaves waiting.
fn notes(path: &Path) -> Result<Vec<String>, String> {
    let (_, config) = configuration(path)?;
    let waiting = alert_store::waiting(&config)?;
    let goals = core_view(&config, &[])?.after_a_cut.into_iter().map(|id| {
        format!(
            "the goal of {id} goes on by itself after a step that was cut, as its person was told: an earlier entry leaves it waiting until somebody writes there"
        )
    });
    Ok(waiting
        .into_iter()
        .map(|p| {
            format!(
                "alert {} ({:?}) is not delivered yet: it stays in alerts-later.json, and the next entry that reads that file delivers it",
                p.incident, p.stage
            )
        })
        .chain(goals)
        .collect())
}

/// What is in the way of an earlier entry.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    blockers: Vec<String>,
    /// Nothing but time is, and until when.
    until: Option<Timestamp>,
}

/// What keeps an earlier entry, of a release that says `reads` of itself,
/// from taking over now. With nothing that does, what it needs of the requests
/// of projects is left for it ([`Core::leave_for_earlier`]): an error where this
/// entry is not down, or that fails. With `only_looks` nothing is left, and the
/// entry may run. The pause is read once, for all that is said of it. A
/// release that serves projects is asked of the memory bindings, where it does
/// not read those of DMK v4, of the being's home and of what was heard.
pub(crate) fn check(path: &Path, reads: u32, only_looks: bool) -> Result<Found, String> {
    if reads >= STATE {
        return Ok(Found::default());
    }
    let paused = paused(path, reads)?;
    let mut blockers = Vec::from_iter(paused.map(|until| {
        let until = daimon_core::engine::people_time(until);
        format!("{PAUSED}{until}: wait for it, or the person sends /resume all")
    }));
    let (_, config) = configuration(path)?;
    if reads < APP_HOME && config.app_home.is_some() {
        blockers.push(
            "this being is only in DaimonApp (`app_home`), which no earlier release serves".into(),
        );
    }
    if reads < MEMORIES {
        blockers.extend(converted_bindings(&config)?);
    }
    let mut view = core_view(&config, &[])?;
    let before = reads < HEARD;
    let owes = (
        reads < PROJECTS && view.owes_earlier,
        before && view.owes_heard,
    );
    if before {
        blockers.extend(std::mem::take(&mut view.heard_open).iter().map(|open| {
            format!(
                "{open} is under way, and an earlier entry would lose where it was heard; {GOES_BACK_BY_ITSELF}, or a person closes it (`daimon-release close-projects`)"
            )
        }));
        blockers.extend(asked_on_heard(&config, reads)?);
    }
    if reads < PROJECTS {
        blockers.extend(projects(view));
    }
    if reads == 0 {
        blockers.extend(before_the_first(path)?);
    }
    if blockers.is_empty() && !only_looks {
        leave(&config, reads, owes)?;
    }
    let until = paused.filter(|_| blockers.len() == 1);
    Ok(Found { blockers, until })
}

/// The requests made on what a microphone heard that are open, of any
/// conversation of this host: who has one may ask this one, and it may have come
/// to this one with no entry to take it. In words.
fn asked_on_heard(config: &Config, reads: u32) -> Result<Vec<String>, String> {
    if !there(&config.flag_store)? {
        return Ok(Vec::new());
    }
    let open = snapshot(&config.flag_store, JOURNAL, false, |copy| {
        let flag = FlagStore::open(copy).map_err(|e| e.to_string())?;
        flag.on_heard(reads).map_err(|e| e.to_string())
    })?;
    let said = open.iter().map(|o| {
        format!(
            "{o} is open, and an earlier entry would lose where it was heard; {GOES_BACK_BY_ITSELF}, or a person closes it (`daimon-release close-projects` in the Topic of {})",
            o.requester
        )
    });
    Ok(said.collect())
}

/// Leaves for an earlier entry, of a release that says `reads` of itself, what it
/// needs of the requests of projects, and sets aside what was heard, in the core
/// and in the journal: each only where there is some. From here on no producer
/// gives this conversation what that entry does not know.
fn leave(config: &Config, reads: u32, (projects, heard): (bool, bool)) -> Result<(), String> {
    let key = ConversationKey::new(&config.conversation.id);
    let aside = |flag: &mut FlagStore| {
        let n = flag.set_aside(&key, reads).map_err(|e| e.to_string())?;
        if n > 0 {
            eprintln!("daimon-entry: {n} in the journal set aside until a later release serves");
        }
        Ok(())
    };
    if !projects && !heard {
        if !there(&config.flag_store)? {
            return Ok(());
        }
        let mut flag = FlagStore::open(&config.flag_store).map_err(|e| e.to_string())?;
        let _writer = crate::writer_lock(&config.flag_store, &key, Duration::ZERO)
            .map_err(|e| format!("stop its entry first: {e}"))?;
        return aside(&mut flag);
    }
    crate::sessions::with_it_down(config, Duration::ZERO, |core, now, flag| {
        if projects {
            core.leave_for_earlier(now).map_err(|e| e.to_string())?;
        }
        if heard {
            core.set_heard_aside(now).map_err(|e| e.to_string())?;
        }
        flag.with(aside).ok_or("engine flag store poisoned")?
    })
}

/// The memory bindings of the harnesses' MCP lists that only a release that
/// says 4 or more reads. This does not end by itself.
fn converted_bindings(config: &Config) -> Result<Vec<String>, String> {
    let adapters = config.harness_adapters()?;
    let mut found = std::collections::BTreeSet::new();
    for list in adapters.values().filter_map(|a| a.mcp_servers.as_deref()) {
        found.extend(only_v4(list)?);
    }
    let said = |binding: PathBuf| {
        format!(
            "a memory binding of DMK v4. Take DMK back to v3 first (`step3 --back` of the host script of the DMK change), then `daimon-release use` again: {}",
            binding.display()
        )
    };
    Ok(found.into_iter().map(said).collect())
}

/// The owner's list of MCP servers, in what is asked of it here: the adapters
/// read the rest (`adapters/kit/src/servers.rs`) and start with none that is
/// malformed.
#[derive(serde::Deserialize)]
struct ServerList {
    servers: Vec<ListedServer>,
}

#[derive(serde::Deserialize)]
struct ListedServer {
    custody: Option<serde_json::Map<String, Value>>,
}

/// A custody that names a recall binding, and whose it must be.
#[derive(serde::Deserialize)]
struct RecallCustody {
    binding: PathBuf,
    being_ref: String,
    body_ref: String,
}

/// A recall binding, in what every release asks of one.
#[derive(serde::Deserialize)]
struct RecallBinding {
    schema: String,
    being_ref: String,
    body_ref: String,
    pools: Vec<RecallPool>,
}

#[derive(serde::Deserialize)]
struct RecallPool {
    #[serde(rename = "name")]
    _name: String,
}

/// The binding's schema of DMK v3 and of DMK v4: no release reads another.
const RECALL_V3: &str = "hmk.deep-recall.binding/v1";
const RECALL_V4: &str = "dmk.deep-recall.binding/v1";

/// The recall bindings that a list names and that have v4's schema. The list
/// is read as the adapters read it, with `{release}` resolved first.
///
/// One that is *not there*, at that path, blocks nothing: it serves no
/// release, this one neither. One that is there and is not a binding that a
/// release serves is an error, as is a list that is not one: it is not known
/// what the earlier release would be left with. It is not all that the adapters
/// check: what both releases refuse alike is not lost by going back. An error
/// names the file and what is wrong, never what the file holds.
fn only_v4(list: &Path) -> Result<Vec<PathBuf>, String> {
    let of = |file: &Path, why: &str| format!("{}: {why}", file.display());
    let body = regular(list)?.ok_or_else(|| of(list, "it is not there"))?;
    let body = daimon_core::release::resolved(body).map_err(|why| of(list, &why))?;
    let mut found = Vec::new();
    for server in parsed::<ServerList>(list, "a list of MCP servers", &body)?.servers {
        let Some(custody) = server.custody else {
            continue;
        };
        let kind = custody.get("kind").and_then(Value::as_str);
        let recall = kind.ok_or_else(|| of(list, "a custody in it says no kind"))? == "dmk_recall";
        if !recall && custody.contains_key("binding") {
            return Err(of(list, "a memory binding in it is of another kind"));
        }
        if !recall {
            continue;
        }
        let named = serde_json::from_value::<RecallCustody>(custody.into()).ok();
        let named = named
            .filter(|n| n.binding.is_absolute())
            .ok_or_else(|| of(list, "the custody of a memory binding is malformed"))?;
        let Some(body) = regular(&named.binding)? else {
            continue;
        };
        let binding: RecallBinding = parsed(&named.binding, "a memory binding", &body)?;
        if ![RECALL_V3, RECALL_V4].contains(&binding.schema.as_str()) {
            return Err(of(&named.binding, "its schema is of no DMK that is known"));
        }
        if binding.being_ref != named.being_ref
            || binding.body_ref != named.body_ref
            || binding.pools.is_empty()
        {
            let why = "it is not of the being and body that the list names, or has no pool";
            return Err(of(&named.binding, why));
        }
        if binding.schema == RECALL_V4 {
            found.push(named.binding);
        }
    }
    Ok(found)
}

/// What a file holds, or None where nothing has that name. A link to nowhere,
/// or what is no file (a pipe would be waited for), is an error.
fn regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let why = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        named => named.map_err(why)?,
    };
    if !std::fs::metadata(path).map_err(why)?.is_file() {
        return Err(format!("{}: it is no file", path.display()));
    }
    std::fs::read(path).map(Some).map_err(why)
}

/// A document, or where it stops being one: serde's own words may quote it.
fn parsed<T: serde::de::DeserializeOwned>(
    path: &Path,
    what: &str,
    body: &[u8],
) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|e| {
        let is = if e.is_data() { what } else { "whole JSON" };
        let (path, line, column) = (path.display(), e.line(), e.column());
        format!("{path}: it is not {is}, from line {line} column {column}")
    })
}

/// What is open in the conversations kept for projects (#1784): it would
/// neither run nor answer it. It stays in the store, for the release that
/// knows it.
fn projects(view: CoreView) -> Vec<String> {
    let open = view.projects.into_iter().map(|(id, open)| {
        format!(
            "conversation {id}, kept for one project, has open work that an earlier entry does not serve: {}; {GOES_BACK_BY_ITSELF}, or a person closes it (`daimon-release close-projects`)",
            open.join("; ")
        )
    });
    let mut said: Vec<String> = open.collect();
    if !view.told {
        said.push(format!(
            "what a conversation kept for a project answered is not given to whoever asked yet, and an earlier entry would not give it; {GOES_BACK_BY_ITSELF}"
        ));
    }
    said
}

/// Whether these settings are of the project that the conversation has in its
/// store, which a start would refuse otherwise
/// ([`daimon_core::Core::set_project`]).
pub(crate) fn keeps_project(config: &Config, of: &crate::project::Settings) -> Result<(), String> {
    let has = core_view(config, &[])?.project;
    daimon_core::project::stays(
        &config.conversation.id,
        has.as_deref(),
        of.project.as_deref(),
    )
}

/// Whether `why`, by which the `start-topic` of an earlier release gave one
/// up for good, is a pause and nothing else: it does not know that this ends.
pub(crate) fn only_paused(why: &str) -> bool {
    let left = why.split_once(" cannot take: ").map(|(_, left)| left);
    left.is_some_and(|left| left.starts_with(PAUSED) && !left.contains("; "))
}

/// The end of the person's pause of everything, which would not hold in a
/// release that does not read it. The person may have ordered or ended it with
/// nobody serving here: the row says it, and the core only when they last
/// resumed this conversation.
fn paused(path: &Path, reads: u32) -> Result<Option<Timestamp>, String> {
    if reads >= PAUSES {
        return Ok(None);
    }
    let (_, config) = configuration(path)?;
    if !there(&config.flag_store)? {
        return Ok(None);
    }
    let row = snapshot(&config.flag_store, JOURNAL, false, |copy| {
        let flag = FlagStore::open(copy).map_err(|e| e.to_string())?;
        flag.pause().map_err(|e| e.to_string())
    })?;
    // Of most Topics the core need not be read.
    let Some(row) = row.filter(|row| pause::holds(row, None)) else {
        return Ok(None);
    };
    let held = pause::holds(&row, core_view(&config, &[])?.resumed);
    Ok(held.then_some(Timestamp(row.until)))
}

/// What an entry from before the first number reads wrong.
fn before_the_first(path: &Path) -> Result<Vec<String>, String> {
    let (raw, config) = configuration(path)?;
    let mut blockers = refused_settings(&raw);
    // Read in the order an item moves: journal, receipt, core. Before its
    // first receipt, only the journal ties a file (maybe already downloaded)
    // to its message: every media item that waits blocks, unless the core
    // applied it or a receipt the earlier entry reads finished it.
    let waiting = journal_media(&config)?;
    for receipt in receipts(&config.dir.join("media"))? {
        if !media::earlier_reads(&receipt)? {
            blockers.push(format!(
                "a file still waits in a receipt of this release: {}",
                receipt.display()
            ));
        }
    }
    let keys: Vec<String> = waiting.iter().map(|seq| format!("journal:{seq}")).collect();
    let CoreView {
        kept,
        applied,
        bound,
        held,
        ..
    } = core_view(&config, &keys)?;
    // An earlier entry reads it as a wait of the conversation, and never
    // sends it.
    blockers.extend(held);
    // An earlier entry runs one adapter, for `conversation.harness`: a
    // conversation switched to another harness would have every worker
    // refused there.
    if let Some(bound) = bound.filter(|b| b != &config.conversation.harness) {
        blockers.push(format!(
            "the conversation is on harness {bound}, and an earlier entry serves only {}: switch it back first (`daimon-entry switch-harness`)",
            config.conversation.harness
        ));
    }
    for (seq, applied) in waiting.iter().zip(applied) {
        let receipt = config.dir.join("media").join(format!("{seq}.json"));
        if !applied && !media::earlier_finished(&receipt)? {
            blockers.push(format!(
                "journal item {seq} carries a file this release has not finished reading"
            ));
        }
    }
    for id in kept {
        blockers.push(format!(
            "original {id} carries a kept file and is not settled"
        ));
    }
    blockers.extend(publication_holds(&config)?);
    for kind in alert_store::misplaced(&config)? {
        blockers.push(format!(
            "alerts.json still holds the alert `{kind}`, which an earlier entry cannot read: start this release once, which moves it to alerts-later.json"
        ));
    }
    Ok(blockers)
}

/// The durable publication hold (#1829, review of #1862): an earlier entry
/// has no admission for it and no operation to drain, close or release it.
/// The journal's own trigger still refuses the parts it forbids, but a held
/// journal stays with a release that knows the hold; it is never cleared to
/// let a downgrade through. A journal that is not there holds nothing; one
/// that cannot be read is an error.
fn publication_holds(config: &Config) -> Result<Vec<String>, String> {
    let journal = config.dir.join("publications.sqlite");
    if !there(&journal)? {
        return Ok(Vec::new());
    }
    let failed = |e: rusqlite::Error| format!("{}: {e}", journal.display());
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&journal, flags).map_err(failed)?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(failed)?;
    let known: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='conversation_matrix_publication_holds')",
            [],
            |r| r.get(0),
        )
        .map_err(failed)?;
    if !known {
        return Ok(Vec::new());
    }
    let mut rows = conn
        .prepare("SELECT cutover_id, mode FROM conversation_matrix_publication_holds ORDER BY entry_session")
        .map_err(failed)?;
    let held: Vec<(String, String)> = rows
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .and_then(Iterator::collect)
        .map_err(failed)?;
    Ok(held
        .into_iter()
        .map(|(id, mode)| {
            format!(
                "publication hold {id} ({mode}) holds this conversation's journal: an earlier entry neither enforces nor releases it; keep this release until that cutover releases it"
            )
        })
        .collect())
}

/// The receipts of the files being read. Only a directory that is not there
/// at all has none: one that cannot be read is an error, never "nothing".
fn receipts(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
        Ok(m) if !m.is_dir() => return Err(format!("{}: not a directory", dir.display())),
        Ok(_) => {}
    }
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.extension().is_some_and(|e| e == "json") {
            found.push(path);
        }
    }
    Ok(found)
}

/// Whether a file of the store is there; an error when that cannot be known.
fn there(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(format!("{}: not a file", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A directory made for this check alone, for this user only: never one that
/// was there before.
fn private_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for n in 0..64 {
        let dir = base.join(format!(
            "daimon-rollback-check-{}-{nanos}-{n}",
            std::process::id()
        ));
        let mut new = std::fs::DirBuilder::new();
        match new.mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
    Err(format!("{}: no free name", base.display()))
}

/// The tables, with the columns, that a store this check reads must have.
type Schema = &'static [(&'static str, &'static [&'static str])];

const JOURNAL: Schema = &[
    (
        "journal",
        &[
            "seq",
            "conversation",
            "entry",
            "kind",
            "dedup",
            "payload",
            "at",
            "taken_by",
            "applied",
        ],
    ),
    ("cursors", &["conversation", "engine", "position"]),
];

const CORE: Schema = &[
    ("docs", &["kind", "id", "body"]),
    ("meta", &["key", "value"]),
];

/// A snapshot of a live store, taken in one read transaction through SQLite
/// (its log included, whatever is checkpointed meanwhile) into a private
/// directory, which `read` gets after the snapshot is found to have `schema`;
/// the directory goes after. The live store is opened read-only and never
/// initialized: an empty, unrelated or incomplete one is an error.
fn snapshot<R, E: From<String>>(
    live: &Path,
    schema: Schema,
    paused: bool,
    read: impl FnOnce(&Path) -> Result<R, E>,
) -> Result<R, E> {
    let failed = |e: rusqlite::Error| format!("{}: {e}", live.display());
    let dir = private_dir()?;
    let copy = dir.join(live.file_name().unwrap_or_default());
    let done = (|| {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let source = Connection::open_with_flags(live, flags).map_err(failed)?;
        source
            .busy_timeout(Duration::from_secs(10))
            .map_err(failed)?;
        // The read transaction starts here, and every page comes from it.
        source.execute_batch("BEGIN").map_err(failed)?;
        let first = "SELECT count(*) FROM sqlite_master";
        source
            .query_row(first, [], |r| r.get::<_, i64>(0))
            .map_err(failed)?;
        if paused {
            pause();
        }
        let mut target = Connection::open(&copy).map_err(failed)?;
        {
            // All of it in one step, from that one transaction.
            let backup = Backup::new(&source, &mut target).map_err(failed)?;
            let step = backup.step(-1).map_err(failed)?;
            if !matches!(step, StepResult::Done) {
                return Err(format!("{}: not read whole ({step:?})", live.display()).into());
            }
        }
        source.execute_batch("COMMIT").map_err(failed)?;
        has(&target, schema).map_err(|e| format!("{}: {e}", live.display()))?;
        drop(target);
        read(&copy)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    done
}

/// Whether a store has these tables with these columns.
fn has(store: &Connection, schema: Schema) -> Result<(), String> {
    for (table, columns) in schema {
        let mut found = store
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .map_err(|e| e.to_string())?;
        let found: Vec<String> = found
            .query_map([table], |r| r.get(0))
            .and_then(Iterator::collect)
            .map_err(|e| e.to_string())?;
        if found.is_empty() {
            return Err(format!("not the store expected: no table `{table}`"));
        }
        if let Some(column) = columns.iter().find(|c| !found.iter().any(|f| f == *c)) {
            return Err(format!(
                "not the store expected: no column `{column}` in `{table}`"
            ));
        }
    }
    Ok(())
}

/// A test's hold inside the journal's read transaction: with
/// `DAIMON_ROLLBACK_PAUSE` naming a file, it is written and the check waits
/// (a minute at most) until it is gone.
fn pause() {
    let Some(marker) = std::env::var_os("DAIMON_ROLLBACK_PAUSE") else {
        return;
    };
    let marker = PathBuf::from(marker);
    if std::fs::write(&marker, b"paused").is_err() {
        return;
    }
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while marker.exists() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The media items of this conversation that wait in the journal: claimed and
/// not confirmed, or not claimed yet. Read from a snapshot: nothing is claimed
/// or confirmed. A journal that cannot be read is an error.
fn journal_media(config: &Config) -> Result<Vec<u64>, String> {
    let store = &config.flag_store;
    if !there(store)? {
        return Err(format!("{}: no journal", store.display()));
    }
    snapshot(store, JOURNAL, true, |copy| {
        let flag = FlagStore::open(copy).map_err(|e| e.to_string())?;
        let key = ConversationKey::new(&config.conversation.id);
        let waiting = flag
            .waiting_conversation(Engine::New, &key)
            .map_err(|e| e.to_string())?;
        let media = waiting
            .iter()
            .filter(|e| matches!(item(config, e), Item::Media(..)));
        Ok(media.map(|e| e.seq).collect())
    })
}

/// What the core holds.
#[derive(Default)]
struct CoreView {
    /// The originals not settled that carry a kept file.
    kept: Vec<String>,
    /// Whether each journal key was applied.
    applied: Vec<bool>,
    /// The conversation's bound harness.
    bound: Option<String>,
    /// Its held requests, and what else an earlier entry would misread.
    held: Vec<String>,
    /// The conversations whose goal is to go on after a cut step.
    after_a_cut: Vec<String>,
    /// The person's last Resume here, which a pause from before does not hold.
    resumed: Option<Order>,
    /// The project it has, or waits for.
    project: Option<String>,
    /// What is open in the conversations kept for projects.
    projects: Vec<(String, Vec<String>)>,
    /// An earlier entry needs what was not left for it of their requests.
    owes_earlier: bool,
    /// What was heard is to be set aside for it.
    owes_heard: bool,
    /// What was heard and a turn has, and what is open of what was asked on it.
    heard_open: Vec<String>,
    /// Whoever asked them has what they answered.
    told: bool,
}

/// Read from a snapshot of the store. A log without its store is an error.
fn core_view(config: &Config, keys: &[String]) -> Result<CoreView, Unfit> {
    let store = config.dir.join("core.sqlite");
    if !there(&store)? {
        if there(&config.dir.join("core.sqlite-wal"))? {
            return Err(format!("{}: a log without its store", store.display()).into());
        }
        return Ok(CoreView {
            told: true,
            applied: vec![false; keys.len()],
            ..CoreView::default()
        });
    }
    snapshot(&store, CORE, false, |copy| {
        let store = Store::open(copy)?;
        // Nothing of the entry is written: no outputs either.
        let mut at_rest = core_config(config);
        at_rest.adapter.outputs = None;
        let core = Core::open(store, at_rest, Timestamp::now())?;
        let kept = core
            .kept_waiting()
            .into_iter()
            .map(|id| id.as_str().to_string());
        let applied = keys
            .iter()
            .map(|k| core.applied(k).map_err(|e| e.to_string()));
        let home = daimon_core::ids::ConversationId::new(&config.conversation.id);
        let bound = core
            .observe()
            .conversations
            .into_iter()
            .find(|c| c.id == home)
            .and_then(|c| c.harness);
        let mut held: Vec<String> = (core.observe().consultations.iter())
            .filter(|c| c.held().is_some() && c.state == ConsultationState::Open)
            .map(|c| format!(
                "commission {} is a request held until its conditions: let it be sent or expire, or have the conversation withdraw it (`report` with declined)",
                c.id
            ))
            .collect();
        // An earlier entry takes it for a new message, and does all of it again.
        // One in a turn too: what the harness did not take goes back to the queue.
        held.extend(
            (core.observe().originals.iter())
                .filter(|o| o.again.is_some())
                .filter(|o| {
                    matches!(
                        o.phase,
                        Phase::Queued
                            | Phase::Submitting
                            | Phase::Accepted
                            | Phase::RetainedUnsent { .. }
                    )
                })
                .map(|o| {
                    format!(
                        "message {} is given again to resume a goal: start this release and let that turn end, or /stop the conversation, which drops it while it waits",
                        o.id
                    )
                }),
        );
        // An earlier entry would never let that goal go on.
        if let Some(id) = crate::maintenance::open(&core).map_err(|e| e.to_string())? {
            held.push(format!(
                "the operator's pause {id} of the goal is not over: wait for it or end it (`daimon-entry goal-pause --id {id} --restore`)"
            ));
        }
        let applied = applied.collect::<Result<_, _>>()?;
        let after_a_cut = core.goals_after_a_cut_step().into_iter().map(|id| id.0);
        Ok(CoreView {
            kept: kept.collect(),
            applied,
            bound,
            held,
            after_a_cut: after_a_cut.collect(),
            resumed: core.resumed_last(&home),
            project: {
                let stands = core.project_stands(&home);
                stands.project.or(stands.wanted)
            },
            projects: (core.projects_begun().into_iter())
                .map(|(id, open)| (id.0, open))
                .collect(),
            owes_earlier: core.owes_earlier(),
            owes_heard: core.owes_heard_aside(),
            heard_open: (core.heard_open().into_iter())
                .map(|(_, open)| open)
                .collect(),
            told: told(config, &core)?,
        })
    })
}

/// Whether whoever asked the conversations kept for projects has the answers,
/// found in a copy of the ledger. Only where there is such a conversation.
fn told(config: &Config, core: &Core) -> Result<bool, String> {
    let home = daimon_core::ids::ConversationId::new(&config.conversation.id);
    if core.projects_of(&home).is_empty() {
        return Ok(true);
    }
    let ledger = &config.flag_store;
    snapshot(ledger, JOURNAL, false, |copy| {
        let copy = FlagStore::open(copy).map_err(|e| e.to_string())?;
        let copy = crate::Flag(std::sync::Mutex::new(copy));
        crate::ledger::projects_told(core, home.as_str(), &copy)
            .ok_or_else(|| format!("{}: what was answered cannot be read", ledger.display()))
    })
}

#[cfg(test)]
#[path = "../tests/unit/rollback.rs"]
mod tests;
