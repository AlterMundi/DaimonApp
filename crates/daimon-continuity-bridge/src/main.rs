//! `daimon-continuity-bridge`: the translation between the engines' bundles
//! for the handover driver (R2/R3).
//!
//! ```text
//! daimon-continuity-bridge to-core M1.json.gz KEY HARNESS BEING EMBODIMENT [FILES_DIR] > core.json
//! daimon-continuity-bridge to-old CORE.json BASE_M1.json.gz OUT_M1.json.gz  > carry.json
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

use std::io::Write;

use daimon_continuity_bridge::{Target, core_to_old, old_to_core};
use daimon_core::model::Embodiment;
use serde_json::{Value, json};

fn read_m1(path: &str) -> Result<Value, String> {
    daimon_continuity_bridge::read_m1(std::path::Path::new(path))
}

fn write_m1(path: &str, v: &Value) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    gz.write_all(v.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    gz.finish().map(|_| ()).map_err(|e| e.to_string())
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
        "to-old" => {
            let core = serde_json::from_str(
                &std::fs::read_to_string(arg(args, 1)?).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let base = read_m1(arg(args, 2)?)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let rollback =
                core_to_old(&core, &base, &format!("@{now}")).map_err(|e| e.to_string())?;
            write_m1(arg(args, 3)?, &rollback.bundle)?;
            Ok(
                json!({ "carry": rollback.carry, "carry_web": rollback.carry_web,
                "carry_instructions": rollback.carry_instructions }),
            )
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
