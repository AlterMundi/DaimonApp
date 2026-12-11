//! `daimon-conformance --adapter <executable> [--adapter-arg A]... --profile <profile> [--case <filter>] [--json <file>]`
//!
//! Runs the A.4 suite against an adapter under one profile and prints one
//! line per case. Exit status 0 only when every applicable case passed (R4).

use std::path::PathBuf;

use daimon_conformance::{AdapterSpec, run_profile};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut adapter = None;
    let mut adapter_args = Vec::new();
    let mut profiles = Vec::new();
    let mut filter = None;
    let mut json = None;
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--adapter" => adapter = it.next().map(PathBuf::from),
            "--adapter-arg" => adapter_args.extend(it.next().cloned()),
            "--profile" => profiles.extend(it.next().cloned()),
            "--case" => filter = it.next().cloned(),
            "--json" => json = it.next().map(PathBuf::from),
            _ => {
                eprintln!(
                    "usage: daimon-conformance --adapter <executable> [--adapter-arg A]... --profile <profile>... [--case <filter>] [--json <file>]"
                );
                std::process::exit(2);
            }
        }
    }
    let Some(program) = adapter else {
        eprintln!("--adapter is required");
        std::process::exit(2);
    };
    let spec = AdapterSpec {
        program,
        args: adapter_args,
    };
    let mut all = Vec::new();
    let mut failed = false;
    for profile in &profiles {
        match run_profile(&spec, profile, filter.as_deref()) {
            Ok(results) => {
                for r in &results {
                    println!(
                        "{:8} {:16} {:48} {:>6} ms{}",
                        r.status,
                        r.profile,
                        r.case,
                        r.ms,
                        r.detail
                            .as_ref()
                            .map(|d| format!("\n    {d}"))
                            .unwrap_or_default()
                    );
                    failed |= r.status == "failed";
                }
                all.extend(results);
            }
            Err(e) => {
                println!("failed   {profile:16} descriptor: {e}");
                failed = true;
            }
        }
    }
    if let Some(path) = json {
        let _ = std::fs::write(path, serde_json::to_vec_pretty(&all).unwrap_or_default());
    }
    std::process::exit(i32::from(failed));
}
