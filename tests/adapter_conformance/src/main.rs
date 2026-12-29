//! `daimon-conformance --adapter <executable> [--adapter-arg A]... --profile <profile> [--case <filter>] [--json <file>]`
//!
//! Runs the A.4 suite against an adapter under one profile and prints one
//! line per case. Exit status 0 only when every applicable case passed (R4).
//!
//! `daimon-conformance --end-worker <state dir> <pid> <start> <boot>` ends one
//! worker as the core and the adapters do: for the tests that kill whoever ends
//! one, half way.

use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_conformance::{AdapterSpec, run_profile};
use daimon_core::lease;
use daimon_core::process::ProcessId;

fn end_worker(args: &[String]) -> i32 {
    let [dir, pid, start, boot] = args else {
        return 2;
    };
    let (Ok(pid), Ok(start)) = (pid.parse(), start.parse()) else {
        return 2;
    };
    let boot = boot.clone();
    let worker = ProcessId { pid, start, boot };
    let within = Duration::from_secs(10);
    i32::from(!lease::end(Some(Path::new(dir)), &worker, within))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--end-worker") {
        std::process::exit(end_worker(&args[2..]));
    }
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
