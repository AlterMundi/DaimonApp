//! `daimon-engine-flag`: the flag steps of a handover (R2/R3) and the
//! flag's state, for the handover driver and the runbooks. Every command
//! prints one JSON document; the exit status is non-zero on refusal.
//!
//! ```text
//! daimon-engine-flag STORE owner KEY
//! daimon-engine-flag STORE owners
//! daimon-engine-flag STORE assign KEY old|new
//! daimon-engine-flag STORE handover KEY
//! daimon-engine-flag STORE journal KEY
//! daimon-engine-flag STORE history KEY
//! daimon-engine-flag STORE obligations KEY
//! daimon-engine-flag STORE begin KEY old|new LEASE_MS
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
//! daimon-engine-flag STORE recover
//! daimon-engine-flag STORE hold KEY old|new
//! daimon-engine-flag STORE publish-hold KEY old|new GENERATION BINDING
//! daimon-engine-flag STORE release-hold KEY old|new GENERATION
//! daimon-engine-flag STORE take-hold KEY old|new GENERATION BINDING old|new OWNER_REVISION
//! daimon-engine-flag STORE bridge-reserve KEY old|new OWNER_REVISION
//! daimon-engine-flag STORE release-direct ADMISSION
//! ```

#![forbid(unsafe_code)]

use std::path::Path;

use daimon_engine_flag::{ConversationKey, Engine, FlagError, FlagStore, WriterEvidence};
use serde_json::{Value, json};

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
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

fn engine(args: &[String], n: usize) -> Result<Engine, String> {
    Engine::parse(arg(args, n)?).map_err(|e| e.to_string())
}

fn value<T: serde::Serialize>(r: Result<T, FlagError>) -> Result<Value, String> {
    r.map_err(|e| e.to_string())
        .and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
}

fn command(store: &mut FlagStore, args: &[String]) -> Result<Value, String> {
    let t = now();
    let cmd = arg(args, 0)?;
    let key = || arg(args, 1).map(ConversationKey::new);
    match cmd {
        "owner" => value(store.owner(&key()?)),
        "owners" => value(store.owners()),
        // A conversation created for an engine owns it from its creation
        // (refused once anything of it is recorded: that moves only by R2).
        "assign" => value(store.assign(
            &key()?,
            Engine::parse(arg(args, 2)?).map_err(|e| e.to_string())?,
            t,
        )),
        "handover" => value(store.handover(&key()?)),
        "journal" => value(store.journal(&key()?)),
        "history" => value(store.history(&key()?)),
        "obligations" => value(store.obligation_events(&key()?)),
        "begin" => {
            let to = Engine::parse(arg(args, 2)?).map_err(|e| e.to_string())?;
            value(store.begin(&key()?, to, t, num(args, 3)?))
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
        "flip" => value(store.flip(arg(args, 1)?, t)),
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
            value(store.admit(&key()?, receiving, entry, kind, arg(args, 5)?, &payload, t))
        }
        "recover" => value(store.recover(t)),
        // Producer holds (#1823 P3): what the other engine's attention
        // verifies before it starts.
        "hold" => value(store.hold(&key()?, engine(args, 2)?)),
        "publish-hold" => {
            value(store.publish_hold(&key()?, engine(args, 2)?, num(args, 3)?, arg(args, 4)?, t))
        }
        "release-hold" => value(store.release_hold(&key()?, engine(args, 2)?, num(args, 3)?, t)),
        "take-hold" => match store.take_hold(
            &key()?,
            engine(args, 2)?,
            (num(args, 3)?, arg(args, 4)?),
            (engine(args, 5)?, num(args, 6)?),
            t,
        ) {
            Ok(taken) => taken
                .map_err(|refusal| refusal.to_string())
                .and_then(|h| serde_json::to_value(h).map_err(|e| e.to_string())),
            Err(e) => Err(e.to_string()),
        },
        "bridge-reserve" => {
            value(store.bridge_reserve(&key()?, engine(args, 2)?, num(args, 3)?, t))
        }
        "release-direct" => value(store.release_direct(num(args, 1)?)),
        other => Err(format!("unknown command {other}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-engine-flag STORE COMMAND ...");
        std::process::exit(2);
    };
    let result = FlagStore::open(Path::new(path))
        .map_err(|e| e.to_string())
        .and_then(|mut store| command(&mut store, &args[1..]));
    match result {
        Ok(v) => println!("{v}"),
        Err(e) => {
            println!("{}", json!({ "error": e }));
            std::process::exit(1);
        }
    }
}
