//! - `daimon-reception serve CONFIG`: answers the apps of the person over HTTP.
//! - `daimon-reception check CONFIG`: whether it could, without serving.
//! - `daimon-reception ask CONFIG`: answers what comes on its input, a JSON object
//!   on each line (`{"operation": "stream.events", "before": 0}`), with one line
//!   each. It opens no port.
//! - `daimon-reception devices CONFIG`: the devices that have access, one on each
//!   line, and whether each one comes by this door or still goes by the web.
//! - `daimon-reception files CONFIG [let-go]`: how many of the files are kept that
//!   rows name, and how much they take, as JSON. With `let-go`, those that no row
//!   names any more go.
//! - `daimon-reception voice CONFIG`: the voice that reads aloud, and who chose it.
//! - `daimon-reception asks CONFIG`: the apps that wait to be accepted, one on each
//!   line.
//! - `daimon-reception accept CONFIG [CODE] --operator WHO [--authorization WORDS]`:
//!   accepts one for the person: the one with this code, or the only one that waits.
//!   Who answers for it is kept, and the words as what was said. It says what it did, and
//!   ends well only if one was accepted.

#![forbid(unsafe_code)]

use std::io::{BufRead as _, Write as _};
use std::process::ExitCode;

use daimon_reception::{Answer, Ask, Config, Door, Operator, Refusal, files, list, serve};
use serde_json::json;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["serve", config] => read(config).and_then(serves),
        ["check", config] => read(config).and_then(|config| checks(&config)),
        ["ask", config] => read(config).and_then(|config| ask(&config)),
        ["devices", config] => read(config).and_then(|config| devices(&config)),
        ["voice", config] => read(config).and_then(|c| lines(&[daimon_reception::voice(&c)?])),
        ["files", config] => read(config).and_then(|config| told(&config, false)),
        ["files", config, "let-go"] => read(config).and_then(|config| told(&config, true)),
        ["asks", config] => read(config).and_then(|config| asks(&config)),
        ["accept", config, ref rest @ ..] => read(config).and_then(|c| accept(&c, rest)),
        _ => {
            eprintln!(
                "usage: daimon-reception serve|check|ask|devices|voice|asks CONFIG, or files CONFIG [let-go]"
            );
            eprintln!(
                "       daimon-reception accept CONFIG [CODE] --operator WHO [--authorization WORDS]"
            );
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("daimon-reception: {why}");
            ExitCode::FAILURE
        }
    }
}

fn read(path: &str) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

/// The configuration is whole, and the index opens and is the person's.
fn checks(config: &Config) -> Result<(), String> {
    config.listen.ok_or("where it answers is not said")?;
    let devices = config.devices.as_ref().ok_or("the devices are not said")?;
    std::fs::read_dir(&devices.folder).map_err(|e| format!("the devices: {e}"))?;
    let person = (config.person.parse())
        .map_err(|_| format!("the person {} is not a number", config.person))?;
    (devices.settings.now(person)).map_err(|e| format!("what the person may do: {e:?}"))?;
    let state = config.state.as_ref().ok_or("its own folder is not said")?;
    std::fs::read_dir(state).map_err(|e| format!("{}: {e}", state.display()))?;
    let door = Door::open(config).map_err(|e| format!("{e:?}"))?;
    door.newest().map_err(|e| format!("{e:?}"))?;
    Ok(())
}

fn serves(config: Config) -> Result<(), String> {
    checks(&config)?;
    let at = config.listen.ok_or("where it answers is not said")?;
    let run = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    run.block_on(async {
        let listen = tokio::net::TcpListener::bind(at).await;
        serve::run(config, listen.map_err(|e| format!("{at}: {e}"))?).await
    })
}

fn devices(config: &Config) -> Result<(), String> {
    lines(&daimon_reception::devices(config)?)
}

fn asks(config: &Config) -> Result<(), String> {
    lines(&daimon_reception::asks(config)?)
}

fn accept(config: &Config, rest: &[&str]) -> Result<(), String> {
    let (code, rest) = match rest {
        [code, rest @ ..] if !code.starts_with("--") => (Some(*code), rest),
        rest => (None, rest),
    };
    let (operator, said) = match *rest {
        ["--operator", operator] => (operator, None),
        ["--operator", operator, "--authorization", said] => (operator, Some(said)),
        _ => return Err("say who answers for it: --operator WHO [--authorization WORDS]".into()),
    };
    let done = daimon_reception::approve(config, code, &Operator { operator, said })?;
    let why = match done["state"].as_str() {
        Some("accepted") => None,
        Some("choose") => Some("more than one waits: say the code of one"),
        _ => Some("nobody waits with this code"),
    };
    lines(&[done])?;
    why.map_or(Ok(()), |why| Err(why.into()))
}

fn lines(all: &[serde_json::Value]) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    for one in all {
        writeln!(out, "{one}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn told(config: &Config, goes: bool) -> Result<(), String> {
    let told = files(config, goes).map_err(|e| format!("{e:?}"))?;
    println!("{}", json!(told));
    Ok(())
}

fn ask(config: &Config) -> Result<(), String> {
    let mut door = Door::open(config).map_err(|e| format!("{e:?}"))?;
    let run = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let answer = serde_json::from_str::<Ask>(&line)
            .map_err(|_| Refusal::Invalid)
            .and_then(|ask| match ask {
                Ask::Topics { archived } => {
                    let list = list(
                        config.main.as_deref(),
                        config.files.is_some(),
                        archived,
                        door.topics(archived)?,
                    );
                    Ok(Answer::Topics(Box::new(run.block_on(list))))
                }
                ask => door.answer(&ask),
            });
        let told = match answer {
            Ok(answer) => json!({ "answer": answer }),
            Err(why) => {
                if let Refusal::Unavailable(why) = &why {
                    eprintln!("daimon-reception: {why}");
                }
                json!({ "refused": refused(&why) })
            }
        };
        writeln!(out, "{told}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn refused(why: &Refusal) -> &'static str {
    match why {
        Refusal::Invalid => "invalid",
        Refusal::Unknown => "unknown",
        Refusal::Gone => "gone",
        Refusal::Unavailable(_) => "unavailable",
    }
}
