//! `daimon-continuity-bridge`: the translation between the engines' bundles
//! for the handover driver (R2/R3).
//!
//! ```text
//! daimon-continuity-bridge to-core M1.json.gz KEY HARNESS BEING EMBODIMENT [FILES_DIR] > core.json
//! daimon-continuity-bridge to-old CORE.json BASE_M1.json.gz OUT_M1.json.gz  > carry.json
//! ```

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use daimon_continuity_bridge::{Target, core_to_old, old_to_core};
use daimon_core::model::Embodiment;
use serde_json::{Value, json};

fn read_m1(path: &str) -> Result<Value, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut text = String::new();
    flate2::read::GzDecoder::new(file)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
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
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                for (key, data) in daimon_continuity_bridge::carried_files(&m1) {
                    let bytes = decode_b64(&data).ok_or("bad file data")?;
                    let name = key.replace('/', "-");
                    std::fs::write(std::path::Path::new(dir).join(name), bytes)
                        .map_err(|e| e.to_string())?;
                }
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
                "carry_instructions": rollback.carry_instructions, "carry_results": rollback.carry_results }),
            )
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

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut n = 0;
    for c in s.bytes().filter(|c| *c != b'=' && !c.is_ascii_whitespace()) {
        let v = u32::try_from(A.iter().position(|a| *a == c)?).ok()?;
        buf = (buf << 6) | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push(u8::try_from((buf >> n) & 0xff).ok()?);
        }
    }
    Some(out)
}
