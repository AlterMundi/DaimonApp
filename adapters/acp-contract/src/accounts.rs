//! The Google accounts of Antigravity (#1691): which one a turn runs on.
//!
//! The owner names them in order, `--option account=NAME=HOME` for each. Only
//! the HOME of `agy` follows the account. Their conversation stores are one and
//! the same (links in each HOME), so every account loads the same session.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use daimon_adapter_kit::Args;
use daimon_core::model::RefusalReason;
use serde_json::Value;

use crate::antigravity::{Quota, quota_of, usage};

/// How long what `agy usage` said holds.
const READ: Duration = Duration::from_secs(60);
/// How long an account that refused is left alone when it named no reset.
const REFUSED: Duration = Duration::from_secs(600);

/// Why no account serves a turn, and when one may (milliseconds since the
/// epoch).
pub(crate) type Refusal = (RefusalReason, Option<u64>);

struct Account {
    name: String,
    home: String,
    /// What `agy usage` said of all its models (None: it could not be read), and
    /// until when that holds.
    usage: Option<(u64, Option<Value>)>,
    /// The models it refused, until when it is left alone and its reset.
    refused: HashMap<String, (u64, Option<u64>)>,
}

pub(crate) struct Accounts {
    list: Vec<Account>,
    /// The one `agy` runs on.
    now: usize,
}

fn after(time: Duration) -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    u64::try_from((now.unwrap_or_default() + time).as_millis()).unwrap_or(u64::MAX)
}

/// Variables that would take `agy` off the account's own plan, to a key or a
/// project that is paid by use.
fn pays_elsewhere(name: &str) -> bool {
    let of = ["GEMINI_", "GOOGLE_", "AGY_ADC_AUTH", "AGY_LLM_GATEWAY"];
    of.iter().any(|p| name.starts_with(p))
}

/// Past its plan's quota an account may go on with AI credits, which are bought.
/// `agy` takes that setting from a second file where the first does not say it,
/// so only an explicit no counts (names as in agy 1.5.32).
fn on_its_plan(home: &str) -> Result<(), &'static str> {
    let read = |file: &str| {
        let text = std::fs::read(Path::new(home).join(".gemini").join(file)).ok()?;
        serde_json::from_slice::<Value>(&text).ok()
    };
    let settings = read("antigravity-cli/settings.json").ok_or("its settings cannot be read")?;
    if settings.get("modelProvider").is_some() {
        return Err("it runs on an API key (modelProvider)");
    }
    let shared = read("config/config.json").unwrap_or_default();
    if settings["useG1Credits"] != false || shared["userSettings"]["useAiCredits"] == true {
        return Err("its settings do not turn AI credits off (useG1Credits: false)");
    }
    Ok(())
}

impl Account {
    fn quota(&mut self, args: &Args, model: &str) -> Option<Quota> {
        let now = after(Duration::ZERO);
        if let Some((_, reset)) = self.refused.get(model).filter(|(until, _)| *until > now) {
            return Some(Quota {
                left: false,
                reset: *reset,
            });
        }
        if model.is_empty() {
            return None;
        }
        if self.usage.as_ref().is_none_or(|(until, _)| *until <= now) {
            self.usage = Some((after(READ), usage(&args.at_home(&self.home))));
        }
        let (_, usage) = self.usage.as_ref()?;
        quota_of(usage.as_ref()?, model)
    }
}

impl Accounts {
    /// The accounts the owner named, if any. The environment of `agy` then
    /// keeps no other way to pay.
    pub(crate) fn configured(args: &mut Args) -> Result<Option<Self>, String> {
        let mut list: Vec<Account> = Vec::new();
        for (_, given) in args.options.iter().filter(|(k, _)| k == "account") {
            let (name, home) = given.split_once('=').unwrap_or_default();
            let twice = list.iter().any(|a| a.name == name || a.home == home);
            if name.is_empty() || !Path::new(home).is_absolute() || twice {
                return Err(format!(
                    "account {given:?}: NAME=HOME, each once, with an absolute HOME"
                ));
            }
            list.push(Account {
                name: name.into(),
                home: home.into(),
                usage: None,
                refused: HashMap::new(),
            });
        }
        if list.is_empty() {
            return Ok(None);
        }
        let fixed = |a: &String| a.starts_with("--gemini-dir") || a.starts_with("--settings");
        if args.native_args.iter().any(fixed)
            || args.env.iter().any(|(k, _)| k == "ANTIGRAVITY_GEMINI_DIR")
        {
            return Err("with accounts, agy takes its directory and settings from HOME".into());
        }
        args.env.retain(|(k, _)| !pays_elsewhere(k));
        Ok(Some(Self { list, now: 0 }))
    }

    /// Takes the first account with quota for the model, or else the first
    /// whose quota cannot be read; `stay`: the one in use or none. Returns its
    /// HOME, and whether it is another one.
    pub(crate) fn take(
        &mut self,
        args: &Args,
        model: &str,
        stay: bool,
    ) -> Result<(String, bool), Refusal> {
        let (mut unread, mut empty) = (None, Vec::new());
        for (i, a) in self.list.iter_mut().enumerate() {
            if stay && i != self.now {
                continue;
            }
            if let Err(why) = on_its_plan(&a.home) {
                eprintln!("Antigravity account {} is out: {why}", a.name);
                continue;
            }
            match a.quota(args, model) {
                Some(q) if q.left => return Ok(self.on(i)),
                Some(q) => empty.push(q.reset),
                None => unread = unread.or(Some(i)),
            }
        }
        match unread {
            Some(i) => Ok(self.on(i)),
            None if empty.is_empty() => Err((RefusalReason::Unavailable, None)),
            None => Err((RefusalReason::Quota, empty.into_iter().flatten().min())),
        }
    }

    /// The same for a session that opens, which needs no quota.
    pub(crate) fn open(&mut self, args: &Args, model: &str) -> Result<String, Refusal> {
        match self.take(args, model, false) {
            Ok((home, _)) => Ok(home),
            Err(refusal) => {
                let mut list = self.list.iter();
                let usable = list.position(|a| on_its_plan(&a.home).is_ok());
                usable.map(|i| self.on(i).0).ok_or(refusal)
            }
        }
    }

    fn on(&mut self, i: usize) -> (String, bool) {
        let moved = std::mem::replace(&mut self.now, i) != i;
        eprintln!("Antigravity account: {}", self.list[i].name);
        (self.list[i].home.clone(), moved)
    }

    /// The account in use refused a prompt of this model for quota.
    pub(crate) fn refused(&mut self, model: &str, reset: Option<u64>) {
        let until = reset.map_or(after(REFUSED), |at| at.max(after(READ)));
        let refused = &mut self.list[self.now].refused;
        refused.insert(model.into(), (until, reset));
    }

    /// Whether the one in use still cannot be charged.
    pub(crate) fn on_its_plan(&self) -> Result<(), String> {
        let a = &self.list[self.now];
        on_its_plan(&a.home).map_err(|why| format!("Antigravity account {} is out: {why}", a.name))
    }
}
