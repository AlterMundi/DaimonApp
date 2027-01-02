//! `daimon-engine-flag`: the flag steps of a handover (R2/R3) and the
//! flag's state, for the handover driver and the runbooks. Every command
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
//! daimon-engine-flag STORE class KEY REPORT
//! daimon-engine-flag STORE common KEY REPORT
//! daimon-engine-flag STORE classes
//! daimon-engine-flag STORE class-stop CLASS WHY
//! daimon-engine-flag STORE class-go CLASS
//! daimon-engine-flag STORE accepted ID REPORT
//! daimon-engine-flag STORE assign KEY old
//! daimon-engine-flag STORE assign KEY new REPORT
//! daimon-engine-flag STORE handover KEY
//! daimon-engine-flag STORE journal KEY
//! daimon-engine-flag STORE history KEY
//! daimon-engine-flag STORE obligations KEY
//! daimon-engine-flag STORE begin KEY old LEASE_MS
//! daimon-engine-flag STORE begin KEY new LEASE_MS REPORT
//! daimon-engine-flag STORE may-move SECONDS [KEY...]
//! daimon-engine-flag STORE moves
//! daimon-engine-flag STORE begin-asleep KEY LEASE_MS closed|open [WITHDRAWN...]
//! daimon-engine-flag STORE close-old KEY ID BEFORE_MS [TEXT]
//! daimon-engine-flag STORE held HUMAN
//! daimon-engine-flag STORE tell-asked KEY NAME waits|blocked TEXT
//! daimon-engine-flag STORE renew ID LEASE_MS
//! daimon-engine-flag STORE at-rest ID
//! daimon-engine-flag STORE writer ID none|not-declared|EVIDENCE
//! daimon-engine-flag STORE exported ID DIGEST
//! daimon-engine-flag STORE positioned ID
//! daimon-engine-flag STORE imported ID
//! daimon-engine-flag STORE verified ID clean|discrepancies
//! daimon-engine-flag STORE flip ID
//! daimon-engine-flag STORE release ID
//! daimon-engine-flag STORE abort ID REASON
//! daimon-engine-flag STORE stop KEY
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
//! daimon-engine-flag STORE recover
//! ```
//!
//! What gives a conversation to the new core (`assign KEY new`, `begin KEY
//! new`, and the flip of such a handover) refuses without the conversation's
//! acceptance report for this binary's commit (`scripts/topic_acceptance.py`).
//! `begin KEY old`, `abort`, `stop` and `recover` never ask for one.
//! `acceptance` alone prints what a report is made for; with KEY and REPORT it
//! judges one and moves nothing. `birth` judges the report of a topic that was
//! born on the new core, before its entry starts: a row not shown is open at its
//! birth, and it refuses for one that moved, which this store says, or that the
//! old engine served, which it reads in the store that the old engine named here.
//!
//! `class` says which class the topic of a report is of and judges it for all
//! of that class in this release; `common` does it for a topic with no history,
//! the class of one that a person opens. `accepted` gives a handover that began
//! without a report its acceptance: that of the topic's class, or, with a report
//! of its own (`--own`), the topic's alone.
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

use daimon_engine_flag::acceptance::{self, Accepted};
use daimon_engine_flag::heard;
use daimon_engine_flag::notice::{self, Stands};
use daimon_engine_flag::{
    BotBudget, ConversationKey, Engine, FlagError, FlagStore, WriterEvidence,
};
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

/// Where a notice stands, with what its entry knows of it. `given`: one that was
/// written has its entry look at once. Who only asks where it stands moves nothing.
fn noticed(
    store: &FlagStore,
    key: &ConversationKey,
    dedup: &str,
    stands: Stands,
    given: bool,
) -> Value {
    let door = store.door(key).ok().flatten();
    match (stands, door) {
        (Stands::Written, Some(door)) if given => heard::ring(door, key),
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

/// The report at `args[n]`, judged for moving `key` to `to`: nothing for a
/// move to the old engine.
fn gate(
    key: &ConversationKey,
    to: Engine,
    args: &[String],
    n: usize,
) -> Result<Option<Accepted>, String> {
    if to == Engine::Old {
        return Ok(None);
    }
    let path = args
        .get(n)
        .ok_or_else(|| acceptance::without_report(key.as_str()))?;
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    acceptance::accepted(key.as_str(), &report, now()).map(Some)
}

/// `acceptance`: what a report is made for, or the judgement of one.
fn judged(args: &[String]) -> Result<Value, String> {
    if args.len() == 1 {
        return Ok(acceptance::wanted());
    }
    let key = ConversationKey::new(arg(args, 1)?);
    serde_json::to_value(gate(&key, Engine::New, args, 2)?).map_err(|e| e.to_string())
}

/// The flip. A handover into the new core that did not begin under a report
/// of this release does not flip; it can still be aborted.
fn flip(store: &mut FlagStore, id: &str, t: u64) -> Result<Value, String> {
    match store.unaccepted(id, t).map_err(|e| e.to_string())? {
        Some(why) => Err(format!(
            "handover {id} does not flip: {why}; abort it and begin again, with a new report of this release"
        )),
        None => value(store.flip(id, now)),
    }
}

/// The acceptance of the class of the topic that a report is of. `common`: of
/// one with no history.
fn classed(
    store: &FlagStore,
    key: &ConversationKey,
    path: &str,
    common: bool,
) -> Result<Accepted, String> {
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let topic = acceptance::class(key.as_str(), &report, now())?;
    if common && store.old_history(key)? > 0 {
        return Err(format!(
            "{key} is no common topic: the old engine served it"
        ));
    }
    store
        .class_accepted(topic, now())
        .map_err(|e| e.to_string())
}

/// `birth`: the judgement of a topic that was born on the new core.
fn birth(store: &FlagStore, key: &ConversationKey, path: &str) -> Result<Value, String> {
    if !store.born(key).map_err(|e| e.to_string())? {
        return Err(format!(
            "{key} was not born on the new core: it moves, with the report of a move"
        ));
    }
    let served = store.old_history(key)?;
    if served > 0 {
        return Err(format!(
            "{key} was not born on the new core: the old engine served it ({served}). It moves, with the report of a move"
        ));
    }
    let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let born = acceptance::born(key.as_str(), &report, now())?;
    serde_json::to_value(born).map_err(|e| e.to_string())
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
        "class" => value(Ok(classed(store, &key()?, arg(args, 2)?, false)?)),
        "common" => {
            let accepted = classed(store, &key()?, arg(args, 2)?, true);
            // Refused, the one of an earlier release does not stand for it.
            let class = accepted.as_ref().ok().and_then(|a| a.class.as_deref());
            store.common_topic(class).map_err(|e| e.to_string())?;
            value(Ok(accepted?))
        }
        "classes" => value(store.classes()),
        "class-stop" => value(store.class_stop(arg(args, 1)?, Some(arg(args, 2)?), t)),
        "class-go" => value(store.class_stop(arg(args, 1)?, None, t)),
        "accepted" => {
            let id = arg(args, 1)?;
            let path = arg(args, 2)?;
            let key = store
                .handover_named(id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("no handover {id} in progress"))?
                .conversation;
            let report = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let accepted = if acceptance::own(&report) {
                acceptance::accepted(key.as_str(), &report, now())?
            } else {
                classed(store, &key, path, false)?
            };
            value(store.accept(id, &accepted, now()).map(|()| accepted))
        }
        // A conversation created for an engine owns it from its creation
        // (refused once anything of it is recorded: that moves only by R2).
        "assign" => {
            let to = Engine::parse(arg(args, 2)?).map_err(|e| e.to_string())?;
            let accepted = gate(&key()?, to, args, 3)?;
            value(store.assign_with(&key()?, to, now, accepted.as_ref()))
        }
        "handover" => value(store.handover(&key()?)),
        "journal" => value(store.journal(&key()?)),
        "history" => value(store.history(&key()?)),
        "obligations" => value(store.obligation_events(&key()?)),
        "begin" => {
            let to = Engine::parse(arg(args, 2)?).map_err(|e| e.to_string())?;
            let lease = num(args, 3)?;
            let accepted = gate(&key()?, to, args, 4)?;
            value(store.begin_with(&key()?, to, t, lease, accepted.as_ref()))
        }
        // The mover (scripts/topic/open_topic.py): the conversations of the old
        // engine that move at their next message for so long, and no other;
        // and what became of the moves that began so.
        "may-move" => {
            let until = t.saturating_add(num(args, 1)?.saturating_mul(1_000));
            let keys: Vec<_> = args[2..].iter().map(ConversationKey::new).collect();
            value(store.may_move(&keys, until))
        }
        "moves" => value(store.moves_by_message()),
        // The sweep of the ones that sleep (scripts/topic/sweep.py): it begins
        // the move of one with nobody writing, which takes what it was never
        // told but of what it withdrew, and closes what was asked of it before.
        "begin-asleep" => {
            let closed = arg(args, 3)? == "closed";
            let begun = store.begin_asleep(&key()?, t, num(args, 2)?, closed, &args[4..]);
            begun
                .map_err(|e| e.to_string())?
                .map_err(ToString::to_string)
                .and_then(|h| value(Ok(h)))
        }
        "close-old" => {
            let text = args.get(4).map(String::as_str);
            let held = store.close_old(arg(args, 2)?, &key()?, text, num(args, 3)?, t);
            Ok(json!({"held": held.map_err(|e| e.to_string())?}))
        }
        // The mover again, on each of its ticks: whether the old engine is
        // switched off, and what waits for it: what this person said, and what
        // other conversations commissioned.
        "held" => {
            let human = arg(args, 1)?.parse().map_err(|_| "HUMAN is no number")?;
            store.mover_looked(t).map_err(|e| e.to_string())?;
            let off = store.is_off().map_err(|e| e.to_string())?;
            let held = if off { store.held(human) } else { Ok(Vec::new()) };
            let stays = store.stays().map_err(|e| e.to_string())?;
            Ok(json!({"off": off, "held": held.map_err(|e| e.to_string())?, "stays": stays}))
        }
        // And which conversations stay with the engine that is switched off:
        // the Gateway says there that nobody answers.
        "stays" => value(store.say_stays(&args[1..])),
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
        "renew" => value(store.renew(arg(args, 1)?, t, num(args, 2)?)),
        "at-rest" => value(store.at_rest(arg(args, 1)?, t)),
        "writer" => {
            let evidence = match arg(args, 2)? {
                "none" => None,
                "not-declared" => Some(WriterEvidence::NotDeclared),
                other => Some(WriterEvidence::Yielded {
                    evidence: other.to_string(),
                }),
            };
            value(store.writer_yielded(arg(args, 1)?, evidence, t))
        }
        "exported" => value(store.exported(arg(args, 1)?, arg(args, 2)?, t)),
        "positioned" => value(store.positioned(arg(args, 1)?, t)),
        "imported" => value(store.imported(arg(args, 1)?, t)),
        "verified" => value(store.verified(arg(args, 1)?, arg(args, 2)? == "clean", t)),
        "flip" => flip(store, arg(args, 1)?, t),
        "release" => value(store.release(arg(args, 1)?, t)),
        "abort" => value(store.abort(arg(args, 1)?, arg(args, 2)?, t)),
        "stop" => value(store.stop(&key()?, t)),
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
            Ok(json!({"state": noticed(store, &key, dedup, stands, args[0] == "notice")}))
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
        "recover" => value(store.recover(t)),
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
