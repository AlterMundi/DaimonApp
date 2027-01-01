//! `daimon-continuity-bridge`: the translation of the old engine's bundle
//! into the new core's, for the handover driver (R2).
//!
//! ```text
//! daimon-continuity-bridge to-core M1.json.gz KEY HARNESS BEING EMBODIMENT [FILES_DIR] > core.json
//! daimon-continuity-bridge pending M1.json.gz             > pending.json
//! daimon-continuity-bridge closing-message M1.json.gz          > closing.json
//! ```
//!
//! `pending` lists what is still to be done in the old store (the move
//! refuses while any is left); the closing act (`scripts/continuity_close.py`)
//! closes exactly those rows. `closing-message` gives the message the moved
//! conversation gets and the sessions' and modules' list (`text`,
//! `internal`).

#![forbid(unsafe_code)]

use daimon_continuity_bridge::{Target, old_to_core};
use daimon_core::model::Embodiment;
use serde_json::{Value, json};

fn read_m1(path: &str) -> Result<Value, String> {
    daimon_continuity_bridge::read_m1(std::path::Path::new(path))
}

fn arg(args: &[String], n: usize) -> Result<&str, String> {
    args.get(n)
        .map(String::as_str)
        .ok_or_else(|| format!("missing argument {n}"))
}

fn run(args: &[String]) -> Result<Value, String> {
    match arg(args, 0)? {
        "to-core" => {
            let m1 = read_m1(arg(args, 1)?)?;
            let target = Target {
                conversation: arg(args, 2)?.into(),
                harness: arg(args, 3)?.into(),
                embodiment: Embodiment {
                    being: arg(args, 4)?.into(),
                    embodiment: arg(args, 5)?.into(),
                },
            };
            let core = old_to_core(&m1, &target).map_err(|e| e.to_string())?;
            // The carried files go to the incoming engine's file store.
            if let Some(dir) = args.get(6) {
                daimon_continuity_bridge::write_carried_files(&m1, std::path::Path::new(dir))?;
            }
            serde_json::to_value(core).map_err(|e| e.to_string())
        }
        "pending" => {
            let m1 = read_m1(arg(args, 1)?)?;
            Ok(
                json!({"key": format!("{}:{}", m1["conversation"]["chat"], m1["conversation"]["thread"]),
                      "chat": m1["conversation"]["chat"], "thread": m1["conversation"]["thread"],
                      "pending": daimon_continuity_bridge::pending(&m1)}),
            )
        }
        "closing-message" => {
            let m1 = read_m1(arg(args, 1)?)?;
            let c = daimon_continuity_bridge::closing_message(&m1);
            Ok(json!({"text": c.text, "internal": c.internal}))
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(v) => println!("{v}"),
        Err(e) => {
            println!("{}", json!({ "error": e }));
            std::process::exit(1);
        }
    }
}
