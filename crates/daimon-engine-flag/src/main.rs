//! `daimon-engine-flag`: the state of the store that the Gateway and the
//! entries share, for the opener of the topics and the runbooks. Every command
//! prints one JSON document; the exit status is non-zero on refusal.
//!
//! ```text
//! daimon-engine-flag STORE owner KEY
//! daimon-engine-flag STORE owners
//! daimon-engine-flag STORE waiting
//! daimon-engine-flag STORE pause
//! daimon-engine-flag STORE opener-worked
//! daimon-engine-flag STORE new-topics
//! daimon-engine-flag STORE bot-write BOT
//! daimon-engine-flag STORE bot-limited BOT SECONDS
//! daimon-engine-flag STORE identity
//! daimon-engine-flag STORE of IDENTITY COMMAND ...
//! daimon-engine-flag acceptance
//! daimon-engine-flag acceptance KEY REPORT
//! daimon-engine-flag STORE birth KEY REPORT
//! daimon-engine-flag STORE common KEY REPORT
//! daimon-engine-flag STORE classes
//! daimon-engine-flag STORE class-stop CLASS WHY
//! daimon-engine-flag STORE class-go CLASS
//! daimon-engine-flag STORE assign KEY old
//! daimon-engine-flag STORE assign KEY new REPORT
//! daimon-engine-flag STORE journal KEY
//! daimon-engine-flag STORE history KEY
//! daimon-engine-flag STORE obligations KEY
//! daimon-engine-flag STORE tell-asked KEY NAME waits|blocked TEXT
//! daimon-engine-flag STORE admit KEY old|new ENTRY human|return|control DEDUP PAYLOAD_JSON
//! daimon-engine-flag STORE alert KEY DEDUP TEXT
//! daimon-engine-flag STORE notice KEY DEDUP TEXT
//! daimon-engine-flag STORE notice-state KEY DEDUP
//! daimon-engine-flag STORE notice-withdraw KEY DEDUP
//! daimon-engine-flag STORE receives [KEY HOUR DAY]
//! daimon-engine-flag STORE heard [KEY] DEDUP JSON
//! daimon-engine-flag STORE heard-answer KEY DEDUP AFTER WAIT_MS
//! daimon-engine-flag STORE heard-receipt KEY DEDUP PIECE spoken|not_spoken
//! daimon-engine-flag STORE heard-receipt KEY DEDUP PIECE cut TEXT
//! daimon-engine-flag STORE put-away [KEY yes|no WHO [AT]]
//! daimon-engine-flag STORE say-in-app KEY HOME ID TEXT
//! ```
//!
//! `assign KEY new` refuses without the acceptance report of the conversation
//! for this binary's commit (`scripts/topic_acceptance.py`).
//! `acceptance` alone prints what a report is made for; with KEY and REPORT it
//! judges one and writes nothing. `birth` judges the report of a topic that was
//! born on the new core, before its entry starts: a row not shown is open at its
//! birth, and it refuses for one that the Gateway served, which it reads in the
//! store that the Gateway named here. `common` judges it for every topic that uses the same, the class of one
//! that a person opens.
//!
//! `alert` gives a conversation something to act on, as the alerts module's
//! message: it waits in the journal of whichever engine owns it and begins a
//! turn there. The same DEDUP is given once.
//!
//! `notice` is the same for the person ([`daimon_engine_flag::notice`]): the
//! entry says it in the conversation, and no turn begins. The three commands say
//! where it stands: `written`, `withdrawn`, `none`, or, once the entry took it,
//! how it went there, `pending`, `delivered`, `dropped`, `in_doubt`, and `taken`
//! while that is not known. `notice-withdraw` takes back one that is `written`:
//! only after it says `withdrawn` may it be told in another way.
//!
//! `identity` says which store this is, or `null`. With `of IDENTITY` a command is
//! for that store alone: with another one in its place it does nothing and says
//! `another_store`. Where there is none it makes none and fails.
//!
//! `heard` gives it, by the same door, what a microphone heard that calls the
//! daimon ([`daimon_engine_flag::heard`]): it is shown in the conversation as a
//! message that comes in, and so is its answer. With no KEY it goes to the one
//! that `receives` names.
//!
//! `receives` says which conversation receives what comes for the being and
//! names none, or writes it, with how much may be heard there in an HOUR and in
//! a DAY. Nothing is guessed: until it is written there is none.
//!
//! `heard-answer` gives what follows the piece AFTER (0: the first) of the
//! answer to what was heard as DEDUP, as the conversation shows it: a piece as
//! it is written, or that it finished. It waits for it once, up to `WAIT_MS`, and
//! then says that it is not there yet, with the exit status 3. What was heard
//! while another was being answered may share its turn: it then says which DEDUP
//! has the one answer of both (`with`), and gives no pieces.
//!
//! `heard-receipt` says what was heard of a PIECE of that answer as it was read
//! aloud: all of it, nothing, or until it was cut, with the TEXT heard until
//! then, which is its beginning. It is no message and begins no turn: the model
//! reads it with the next thing that it reads there. Said again it is nothing;
//! another outcome for the same piece is refused.
//!
//! `put-away` takes a conversation out of the list that the apps of the person
//! show, or brings it back (`no`), and says through what they asked it (WHO) and,
//! if it was not now, when (AT, ms): the latest that they said stands. With no KEY it only says what there is. It stops nothing of what goes on there.

#![forbid(unsafe_code)]

use std::path::Path;

use daimon_engine_flag::acceptance::{self, Accepted, Born};
use daimon_engine_flag::heard;
use daimon_engine_flag::notice::{self, Stands};
use daimon_engine_flag::{BotBudget, ConversationKey, Engine, FlagError, FlagStore};
use serde_json::{Value, json};

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The local door of the entry that serves a conversation.
fn door(store: &FlagStore, key: &ConversationKey) -> Result<std::path::PathBuf, String> {
    let door = store.door(key).map_err(|e| e.to_string())?;
    door.ok_or_else(|| format!("no entry serves {key}"))
}

/// Where a notice stands, with what its entry knows of it. One that was written
/// has its entry look at once.
fn noticed(store: &FlagStore, key: &ConversationKey, dedup: &str, stands: Stands) -> Value {
    let door = store.door(key).ok().flatten();
    match (stands, door) {
        (Stands::Written, Some(door)) => heard::ring(door, key),
        // What was told long ago is in the journal no more.
        (Stands::Taken | Stands::None, Some(door)) => {
            if let Ok(went) = notice::went(&door, key, dedup)
                && (stands == Stands::Taken || went["state"] != "taken")
            {
                return went["state"].clone();
            }
        }
        _ => {}
    }
    json!(stands)
}

fn arg(args: &[String], n: usize) -> Result<&str, String> {
    args.get(n)
        .map(String::as_str)
        .ok_or_else(|| format!("missing argument {n}"))
}

fn num(args: &[String], n: usize) -> Result<u64, String> {
    arg(args, n)?
        .parse()
        .map_err(|_| format!("argument {n} is not a number"))
}

fn value<T: serde::Serialize>(r: Result<T, FlagError>) -> Result<Value, String> {
    r.map_err(|e| e.to_string())
        .and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
}

/// `acceptance`: what a report is made for, or the judgement of one.
fn judged(args: &[String]) -> Result<Value, String> {
    if args.len() == 1 {
        return Ok(acceptance::wanted());
    }
    let (key, path) = (arg(args, 1)?, arg(args, 2)?);
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::to_value(acceptance::born(key, &report, now())?).map_err(|e| e.to_string())
}

/// `common`: the acceptance of the class of a topic with no history.
fn common(store: &FlagStore, key: &ConversationKey, path: &str) -> Result<Accepted, String> {
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let topic = acceptance::class(key.as_str(), &report, now())?;
    if store.old_history(key)? > 0 {
        return Err(format!("{key} is no common topic: the Gateway served it"));
    }
    store
        .class_accepted(topic, now())
        .map_err(|e| e.to_string())
}

/// The judgement of a topic at its birth.
fn at_birth(key: &ConversationKey, path: &str) -> Result<Born, String> {
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    acceptance::born(key.as_str(), &report, now())
}

/// `birth`: [`at_birth`] of one that is the new core's since it was created, and
/// that the Gateway never served.
fn birth(store: &FlagStore, key: &ConversationKey, path: &str) -> Result<Value, String> {
    if !store.born(key).map_err(|e| e.to_string())? {
        return Err(format!("{key} was not born on the new core"));
    }
    let served = store.old_history(key)?;
    if served > 0 {
        return Err(format!(
            "{key} was not born on the new core: the Gateway served it ({served})"
        ));
    }
    serde_json::to_value(at_birth(key, path)?).map_err(|e| e.to_string())
}

fn command(store: &mut FlagStore, args: &[String]) -> Result<Value, String> {
    let t = now();
    let cmd = arg(args, 0)?;
    let key = || arg(args, 1).map(ConversationKey::new);
    match cmd {
        "owner" => value(store.owner(&key()?)),
        "owners" => value(store.owners()),
        "waiting" => value(store.waiting()),
        // The person's last pause of everything, and what each conversation
        // says of it. Nothing here orders or ends one.
        "pause" => match store.pause().map_err(|e| e.to_string())? {
            Some(p) => {
                let answers = store.pause_answers(&p.id).map_err(|e| e.to_string())?;
                Ok(json!({"pause": p, "holds": p.holds(t), "conversations": answers}))
            }
            None => Ok(Value::Null),
        },
        // The opener of the topics born here (scripts/topic/open_topic.py):
        // that it works, and its writes in the budget every entry shares.
        "opener-worked" => value(store.opener_worked(now())),
        "bot-write" => value(store.bot_write(arg(args, 1)?, now(), false, BotBudget::TELEGRAM)),
        "bot-limited" => {
            let until = now().saturating_add(num(args, 2)?.saturating_mul(1_000));
            value(store.bot_rate_limited(arg(args, 1)?, until))
        }
        "birth" => birth(store, &key()?, arg(args, 2)?),
        "common" => {
            let accepted = common(store, &key()?, arg(args, 2)?);
            // Refused, the one of an earlier release does not stand for it.
            let class = accepted.as_ref().ok().and_then(|a| a.class.as_deref());
            store.common_topic(class).map_err(|e| e.to_string())?;
            value(Ok(accepted?))
        }
        "classes" => value(store.classes()),
        "class-stop" => value(store.class_stop(arg(args, 1)?, Some(arg(args, 2)?), t)),
        "class-go" => value(store.class_stop(arg(args, 1)?, None, t)),
        // A conversation created for the new core is its own from then on
        // (refused once anything of it is recorded).
        "assign" => {
            let (key, to) = (key()?, arg(args, 2)?);
            let to = Engine::parse(to).map_err(|e| e.to_string())?;
            let born = match to {
                Engine::New => Some(at_birth(&key, arg(args, 3)?)?),
                Engine::Gateway => None,
            };
            value(store.assign_with(&key, to, t, born.as_ref()))
        }
        "journal" => value(store.journal(&key()?)),
        "history" => value(store.history(&key()?)),
        "obligations" => value(store.obligation_events(&key()?)),
        // How the opening of a conversation stands, for whoever commissioned
        // something to it.
        "tell-asked" => {
            let blocked = match arg(args, 3)? {
                "blocked" => true,
                "waits" => false,
                other => return Err(format!("{other}: waits or blocked")),
            };
            value(store.tell_asked(&key()?, arg(args, 2)?, blocked, arg(args, 4)?, t))
        }
        "admit" => {
            let receiving = Engine::parse(arg(args, 2)?).map_err(|e| e.to_string())?;
            let entry = daimon_engine_flag::EntryPoint::ALL
                .into_iter()
                .find(|e| e.as_str() == arg(args, 3).unwrap_or_default())
                .ok_or("unknown entry point")?;
            let kind = match arg(args, 4)? {
                "human" => daimon_engine_flag::IngressKind::Human,
                "return" => daimon_engine_flag::IngressKind::Return,
                _ => daimon_engine_flag::IngressKind::Control,
            };
            let payload: Value = serde_json::from_str(arg(args, 6)?).map_err(|e| e.to_string())?;
            if payload["module"] == heard::MODULE {
                return Err("what was heard comes in by `heard`, which counts it".into());
            }
            value(store.admit(&key()?, receiving, entry, kind, arg(args, 5)?, &payload, t))
        }
        "alert" => value(store.journal_for_owner(
            &key()?,
            daimon_engine_flag::EntryPoint::Alert,
            daimon_engine_flag::IngressKind::Return,
            arg(args, 2)?,
            &json!({"module": "alerts", "kind": "alert", "dedup": arg(args, 2)?, "text": arg(args, 3)?}),
            t,
        )),
        "notice" | "notice-state" | "notice-withdraw" => {
            let (key, dedup) = (key()?, arg(args, 2)?);
            let stands = match args[0].as_str() {
                "notice" => {
                    let releases = daimon_engine_flag::installed::folder()?;
                    store.journal_notice(&key, dedup, arg(args, 3)?, &releases, t)?
                },
                "notice-withdraw" => (store.withdraw_notice(&key, dedup, t)).map_err(|e| e.to_string())?,
                _ => store.notice_stands(&key, dedup).map_err(|e| e.to_string())?,
            };
            Ok(json!({"state": noticed(store, &key, dedup, stands)}))
        }
        "heard" => {
            // With or without the conversation.
            let (to, n) = match args.len() {
                3 => (None, 1),
                _ => (Some(key()?), 2),
            };
            let payload = heard::payload(arg(args, n)?, arg(args, n + 1)?, t)?;
            let releases = daimon_engine_flag::installed::folder()?;
            let taken = store.journal_heard(to, payload, &releases, t).map_err(|e| e.to_string())?;
            let taken = taken.ok_or("no conversation is named, and none receives what comes for the being: name it, or write it with `receives KEY HOUR DAY`")?;
            if let Ok(Some(door)) = store.door(&taken.conversation) {
                heard::ring(door, &taken.conversation);
            }
            value(Ok(taken))
        }
        "heard-answer" => {
            let (key, wait) = (key()?, num(args, 4)?);
            if wait > heard::LONGEST_WAIT_MS {
                return Err(format!("WAIT_MS is {} at most", heard::LONGEST_WAIT_MS));
            }
            heard::answer(&door(store, &key)?, &key, (arg(args, 2)?, num(args, 3)?), wait)
        }
        "heard-receipt" => {
            let (key, piece) = (key()?, (arg(args, 2)?, num(args, 3)?));
            let cut = args.get(5).map(String::as_str);
            heard::receipt(&door(store, &key)?, &key, piece, arg(args, 4)?, cut)
        }
        "receives" => {
            if args.len() > 1 {
                let per = |n| num(args, n).and_then(|n| if n > 0 { Ok(n) } else { Err("HOUR and DAY are 1 or more".into()) });
                let receives = heard::Receives {
                    conversation: key()?,
                    hour: per(2)?,
                    day: per(3)?,
                };
                store.set_receives(&receives).map_err(|e| e.to_string())?;
            }
            value(store.receives())
        }
        "put-away" => {
            if args.len() > 1 {
                let away = match arg(args, 2)? {
                    "yes" => true,
                    "no" => false,
                    other => return Err(format!("{other} is neither yes nor no")),
                };
                let at = args.get(4).map_or_else(|| Ok(now()), |_| num(args, 4))?;
                let said = store.put_away(&key()?, away, arg(args, 3)?, at);
                said.map_err(|e| e.to_string())?;
            }
            value(store.all_put_away())
        }
        // Of a being with no Telegram, by who opens and starts its Topics:
        // one sentence of a conversation, which the Gateway shows in the app
        // conversation HOME once for each ID.
        "say-in-app" => value(store.hand_to_gateway(
            &daimon_engine_flag::GatewayDelivery {
                id: arg(args, 3)?.to_string(),
                conversation: key()?,
                surface: "web".to_string(),
                destination: arg(args, 2)?.to_string(),
                message: None,
                text: arg(args, 4)?.to_string(),
                part: 0,
                parts: 1,
                receipt: None,
                asked_by: None,
                file: None,
            },
            t,
        )),
        other => Err(format!("unknown command {other}")),
    }
}

/// A command for one store and no other.
fn only(path: &Path, args: &[String]) -> Result<Value, String> {
    let [identity, command_of @ ..] = args else {
        return Err("of IDENTITY COMMAND".into());
    };
    match FlagStore::of(path, identity) {
        Err(FlagError::AnotherStore) => Ok(json!({"state": "another_store"})),
        Err(e) => Err(e.to_string()),
        Ok(mut store) => command(&mut store, command_of),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-engine-flag STORE COMMAND ...");
        std::process::exit(2);
    };
    let result = if path == "acceptance" {
        judged(&args)
    } else if args.get(1).is_some_and(|a| a == "new-topics") {
        // Whether they open by themselves here, as `/v1/health` says it. A
        // report asks it of the live store, before its release is installed.
        value(FlagStore::read_only(Path::new(path)).and_then(|s| s.new_topics(now())))
    } else if args.get(1).is_some_and(|a| a == "identity") {
        value(FlagStore::identity(Path::new(path)))
    } else if args.get(1).is_some_and(|a| a == "of") {
        only(Path::new(path), &args[2..])
    } else {
        FlagStore::open(Path::new(path))
            .map_err(|e| e.to_string())
            .and_then(|mut store| command(&mut store, &args[1..]))
    };
    match result {
        Ok(v) => {
            println!("{v}");
            if v["state"] == "not_yet" {
                std::process::exit(3);
            }
        }
        Err(e) => {
            println!("{}", json!({ "error": e }));
            std::process::exit(1);
        }
    }
}
