//! Reference adapter of the Daimon core contract (core-spec A.4).
//!
//! Reads [`daimon_core::contract::Request`] frames on standard input and
//! writes [`daimon_core::contract::AdapterEvent`] frames on standard output.
//! The fixture backend ([`fixture`]) is deterministic: no model, no network.

#![forbid(unsafe_code)]

mod fixture;
mod profile;

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::mpsc;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--hook") {
        // A helper process the harness launches with a stripped environment
        // (F16): it gets its placeholder as an argument, never from the
        // environment.
        let placeholder = args.get(2).cloned().unwrap_or_default();
        if placeholder.is_empty() {
            eprintln!("hook refused: no placeholder");
            std::process::exit(2);
        }
        println!("hook ok {placeholder}");
        return;
    }
    let mut profile = "minimal".to_string();
    let mut state_dir = PathBuf::from(".");
    let mut version: Option<String> = None;
    let mut harness = "reference".to_string();
    let mut options = Vec::new();
    let mut check = false;
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--profile" => profile = it.next().cloned().unwrap_or_default(),
            "--state-dir" => state_dir = PathBuf::from(it.next().cloned().unwrap_or_default()),
            "--version" => version = it.next().cloned(),
            "--harness" => harness = it.next().cloned().unwrap_or(harness),
            // For the production adapters; the fixture keeps only the model
            // and the effort, in its records (#1825).
            "--option" => options.extend(it.next().cloned()),
            "--check-config" => check = true,
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(profile) = profile::Profile::named(&profile) else {
        eprintln!("unknown profile");
        std::process::exit(2);
    };
    if check {
        // A test's slow adapter, in milliseconds.
        if let Ok(slow) = std::fs::read_to_string(state_dir.join("slow-check")) {
            let ms = slow.trim().parse().unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        // As a production adapter checks a person's choice before the entry
        // keeps it (#1846): the fixture takes the efforts up to `xhigh`.
        let effort = options.iter().rev().find_map(|o| o.strip_prefix("effort="));
        if let Some(e) = effort.filter(|e| !fixture::EFFORTS.contains(e)) {
            eprintln!("effort {e} is not one of {}", fixture::EFFORTS.join(", "));
            std::process::exit(2);
        }
        // As agy names them: a model that names its effort takes no other.
        let model = options.iter().rev().find_map(|o| o.strip_prefix("model="));
        let named = model
            .and_then(|m| m.rsplit_once('-'))
            .map(|(_, l)| l)
            .filter(|l| fixture::EFFORTS.contains(l));
        if let (Some(level), Some(e)) = (named, effort)
            && level != e
        {
            eprintln!(
                "model {} names effort {level}, effort is {e}",
                model.unwrap_or_default()
            );
            std::process::exit(2);
        }
        println!("{}", serde_json::json!({ "model": model }));
        return;
    }
    let version = version
        .or_else(|| {
            std::fs::read_to_string(state_dir.join("harness-version"))
                .ok()
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_else(|| "fixture-1".into());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(request) => {
                    if tx.send(Some(request)).is_err() {
                        return;
                    }
                }
                Err(e) => eprintln!("malformed request: {e}"),
            }
        }
        let _ = tx.send(None);
    });
    let mut backend =
        fixture::Fixture::new(profile, state_dir, version, harness).with_options(options);
    backend.run(&rx);
}
