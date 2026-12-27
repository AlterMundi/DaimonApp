//! `census M1.json.gz...`: how the import would map every input of each
//! exported conversation (origin, old state -> new state, authorship and
//! return), with counts. Read-only: it reads the bundles and writes nothing.

fn main() {
    let mut failed = false;
    for path in std::env::args().skip(1) {
        match daimon_continuity_bridge::read_m1(std::path::Path::new(&path)) {
            Ok(m1) => {
                println!("{path}");
                for (row, n) in daimon_continuity_bridge::census(&m1) {
                    println!("{n:>7}  {row}");
                }
            }
            Err(e) => {
                eprintln!("{path}: {e}");
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
