//! Whether an MCP server that Claude lost would connect now, tried apart.
//!
//! Claude (2.1.354) reads nothing more, a Stop neither, until the server it
//! was told to connect again has connected or its whole `MCP_TIMEOUT` is over,
//! and it starts that server from zero. So it is told only of one that has
//! just answered here: one that hangs costs no turn anything.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{Server, Transport};
use serde_json::{Value, json};

/// How long a server may take to connect: Claude's `MCP_TIMEOUT` too.
pub const START: Duration = Duration::from_secs(60);
/// How long after one that hung, or that Claude did not connect all the same,
/// the next trial starts.
const AGAIN: Duration = Duration::from_secs(600);

/// Where the trials of a server that was slow or hung stand.
enum State {
    /// Claude waited for it already: no turn waits for its trial.
    Slow,
    Runs(Receiver<bool>),
    Over(Instant),
}

/// The servers of one Claude process that were slow or hung, by name.
#[derive(Default)]
pub struct Trials(HashMap<String, State>);

impl Trials {
    /// A turn goes while Claude is still connecting it.
    pub fn slow(&mut self, name: &str) {
        self.0.entry(name.into()).or_insert(State::Slow);
    }

    pub fn connected(&mut self, name: &str) {
        self.0.remove(name);
    }

    /// Claude did not connect it in time, though it answered here.
    pub fn over(&mut self, name: &str) {
        self.0.insert(name.into(), State::Over(Instant::now()));
    }

    /// Whether Claude can be told to connect this one again now. Waits only
    /// for the first trial of a server that no turn waited for, until `until`.
    pub fn answers(&mut self, server: &Server, env: &[(String, String)], until: Instant) -> bool {
        let Transport::Stdio { command, args } = &server.transport else {
            // Nothing here speaks HTTP: Claude tries it, until it hangs.
            return !self.0.contains_key(&server.name);
        };
        let state = self.0.remove(&server.name);
        let first = state.is_none();
        let ended = match state {
            Some(State::Over(at)) if at.elapsed() < AGAIN => {
                self.0.insert(server.name.clone(), State::Over(at));
                return false;
            }
            Some(State::Runs(end)) => end,
            _ => run(command, args, env),
        };
        let said = if first {
            let left = until.saturating_duration_since(Instant::now());
            ended.recv_timeout(left).ok()
        } else {
            match ended.try_recv() {
                Err(TryRecvError::Empty) => None,
                said => Some(said.unwrap_or(false)),
            }
        };
        match said {
            None => {
                self.0.insert(server.name.clone(), State::Runs(ended));
            }
            // One that fails at once is tried in every turn.
            Some(false) if !first => self.over(&server.name),
            Some(_) => {}
        }
        said == Some(true)
    }
}

/// Starts the server as Claude does, and says whether it connected once that
/// process is gone: two of the same never run together because of this.
fn run(command: &str, args: &[String], env: &[(String, String)]) -> Receiver<bool> {
    let (tell, end) = channel();
    let mut server = Command::new(command);
    server
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    std::thread::spawn(move || {
        let _ = tell.send(connects(&mut server).unwrap_or(false));
    });
    end
}

fn connects(server: &mut Command) -> std::io::Result<bool> {
    let mut child = server.spawn()?;
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let (tell, answer) = channel();
    std::thread::spawn(move || {
        let lines = stdout
            .into_iter()
            .flat_map(|out| BufReader::new(out).lines());
        let said = lines
            .map_while(Result::ok)
            .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
            .find(|v| v["id"] == 1);
        let _ = tell.send(said.is_some_and(|v| v.get("result").is_some()));
    });
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "daimon", "version": "1" } } });
    let sent = stdin.map(|mut to| writeln!(to, "{hello}").map(|()| to));
    let connected = answer.recv_timeout(START).unwrap_or(false);
    // The helper it runs through ends it when its input closes (`launch.rs`).
    drop(sent);
    child.wait()?;
    Ok(connected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(script: &str) -> Server {
        Server {
            name: "notes".into(),
            transport: Transport::Stdio {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
            },
            tools: Vec::new(),
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    const ANSWERS: &str = r#"read x; echo '{"id":1,"result":{}}'"#;

    #[test]
    fn one_that_answers_is_connected_and_one_that_fails_is_tried_every_turn() {
        let mut trials = Trials::default();
        assert!(!trials.answers(&server("exit 1"), &[], soon()));
        assert!(!trials.answers(&server(r#"echo '{"id":1,"error":{}}'"#), &[], soon()));
        assert!(trials.answers(&server(ANSWERS), &[], soon()));
    }

    #[test]
    fn one_that_hangs_holds_one_turn_at_most_and_is_tried_again_later() {
        let mut trials = Trials::default();
        let hangs = server("read x; read y");
        let at = Instant::now();
        assert!(!trials.answers(&hangs, &[], at + Duration::from_millis(200)));
        let held = Instant::now();
        assert!(held - at >= Duration::from_millis(200));
        assert!(!trials.answers(&hangs, &[], soon()));
        assert!(matches!(trials.0["notes"], State::Runs(_)));
        trials.over("notes");
        assert!(!trials.answers(&server(ANSWERS), &[], soon()), "too early");
        assert!(held.elapsed() < Duration::from_secs(4), "it waited again");
        let long_ago = Instant::now().checked_sub(AGAIN).unwrap();
        trials.0.insert("notes".into(), State::Over(long_ago));
        while !trials.answers(&server(ANSWERS), &[], soon()) {
            assert!(matches!(trials.0["notes"], State::Runs(_)));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn no_turn_waits_for_one_that_claude_was_connecting() {
        let mut trials = Trials::default();
        trials.slow("notes");
        let at = Instant::now();
        assert!(!trials.answers(&server("read x; read y"), &[], soon()));
        assert!(at.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn claude_itself_tries_one_over_http_until_it_hangs() {
        let mut trials = Trials::default();
        let mut http = server("");
        http.transport = Transport::Http {
            url: "http://127.0.0.1:1/".into(),
        };
        assert!(trials.answers(&http, &[], soon()));
        trials.over("notes");
        assert!(!trials.answers(&http, &[], soon()));
    }
}
