//! Whether an MCP server that Claude lost would connect now, tried apart.
//!
//! Claude (2.1.354) reads nothing more, a Stop neither, until the server it
//! was told to connect again has connected or its whole `MCP_TIMEOUT` is over,
//! and it starts that server from zero. So it is told only of one that has
//! just answered here: one that hangs costs no turn anything.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{Server, Transport};
use serde_json::{Value, json};

/// How long a server may take to connect: Claude's `MCP_TIMEOUT` too.
pub const START: Duration = Duration::from_secs(60);
/// How long after one that hung, or that Claude did not connect all the same,
/// the next trial starts.
const AGAIN: Duration = Duration::from_secs(600);
/// A turn may wait this long in vain, every time, for one that fails.
const AT_ONCE: Duration = Duration::from_secs(1);
/// A trial that is stopped is gone by then: its helper gives the server two
/// seconds (`launch.rs`).
const GONE: Duration = Duration::from_secs(5);

/// Where the trials of a server that was slow or hung stand.
enum State {
    /// A turn waited for it already: none waits for its trial.
    Slow,
    Runs(Run),
    Over(Instant),
}

/// A trial that runs: how it ends, and what the server says, where nothing
/// ends it.
struct Run {
    end: Receiver<bool>,
    say: Sender<Option<Value>>,
    stopped: bool,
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

    /// Stops the ones that run; a later turn tries again.
    pub fn stop(&mut self) {
        for state in self.0.values_mut() {
            if let State::Runs(run) = state {
                run.stopped = true;
                let _ = run.say.send(None);
            }
        }
    }

    /// Stops them and waits until their servers are gone, before a Claude
    /// starts the same ones: two of one server never run together.
    pub fn end(&mut self) {
        self.stop();
        for (_, state) in self.0.drain() {
            if let State::Runs(run) = state {
                let _ = run.end.recv_timeout(GONE);
            }
        }
    }

    /// Whether Claude can be told to connect this one again now. Waits only
    /// for the first trial of a server that no turn waited for, until `until`.
    pub fn answers(
        &mut self,
        server: &Server,
        env: &[(String, String)],
        workspace: &Path,
        until: Instant,
    ) -> bool {
        let Transport::Stdio { command, args } = &server.transport else {
            // Nothing here speaks HTTP: Claude tries it, until it hangs.
            return !self.0.contains_key(&server.name);
        };
        let began = Instant::now();
        let mut state = self.0.remove(&server.name);
        if let Some(State::Over(at)) = state
            && at.elapsed() < AGAIN
        {
            self.0.insert(server.name.clone(), State::Over(at));
            return false;
        }
        if let Some(State::Runs(run)) = &state
            && run.stopped
            && run.end.try_recv() != Err(TryRecvError::Empty)
        {
            state = Some(State::Slow);
        }
        let first = state.is_none();
        let run = match state {
            Some(State::Runs(run)) => run,
            _ => start(command, args, env, workspace),
        };
        let said = if first {
            run.end
                .recv_timeout(until.saturating_duration_since(began))
                .ok()
        } else {
            match run.end.try_recv() {
                Err(TryRecvError::Empty) => None,
                said => Some(said.unwrap_or(false)),
            }
        };
        match said {
            None => {
                self.0.insert(server.name.clone(), State::Runs(run));
            }
            Some(false) if !first => self.over(&server.name),
            // One that fails at once is tried in every turn.
            Some(false) if began.elapsed() > AT_ONCE => self.slow(&server.name),
            Some(_) => {}
        }
        said == Some(true)
    }
}

/// Starts the server as Claude does, and says whether it connected once that
/// process is gone.
fn start(command: &str, args: &[String], env: &[(String, String)], workspace: &Path) -> Run {
    let ((tell, end), (say, said)) = (channel(), channel());
    let mut server = Command::new(command);
    server
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let heard = say.clone();
    std::thread::spawn(move || {
        let _ = tell.send(connects(&mut server, heard, &said).unwrap_or(false));
    });
    Run {
        end,
        say,
        stopped: false,
    }
}

fn connects(
    server: &mut Command,
    say: Sender<Option<Value>>,
    said: &Receiver<Option<Value>>,
) -> std::io::Result<bool> {
    let mut child = server.spawn()?;
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    std::thread::spawn(move || {
        let lines = stdout
            .into_iter()
            .flat_map(|out| BufReader::new(out).lines());
        for line in lines.map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&line)
                && say.send(Some(v)).is_err()
            {
                return;
            }
        }
        let _ = say.send(None);
    });
    let connected = stdin.is_some_and(|to| shakes_hands(to, said));
    // Its input is closed now: the helper it runs through ends it.
    child.wait()?;
    Ok(connected)
}

/// What Claude waits for when it connects a server: its first answer, and its
/// tools where it has any.
fn shakes_hands(mut to: impl std::io::Write, said: &Receiver<Option<Value>>) -> bool {
    let until = Instant::now() + START;
    let mut ask = |v: Value| writeln!(to, "{v}").is_ok();
    let mut going = ask(
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "daimon", "version": "1" } } }),
    );
    while going {
        let left = until.saturating_duration_since(Instant::now());
        let Ok(Some(v)) = said.recv_timeout(left) else {
            return false;
        };
        if v["id"] == 1 {
            if v["result"]["capabilities"].get("tools").is_none() {
                return v.get("result").is_some();
            }
            going = ask(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                && ask(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
        } else if v["id"] == 2 {
            return true;
        }
    }
    false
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

    fn here() -> &'static Path {
        Path::new("/")
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    const ANSWERS: &str = r#"read x; echo '{"id":1,"result":{}}'"#;

    #[test]
    fn one_that_answers_is_connected_and_one_that_fails_is_tried_every_turn() {
        let mut trials = Trials::default();
        assert!(!trials.answers(&server("exit 1"), &[], here(), soon()));
        assert!(!trials.answers(
            &server(r#"echo '{"id":1,"error":{}}'"#),
            &[],
            here(),
            soon()
        ));
        assert!(trials.answers(&server(ANSWERS), &[], here(), soon()));
    }

    #[test]
    fn one_that_hangs_holds_one_turn_at_most_and_is_tried_again_later() {
        let mut trials = Trials::default();
        let hangs = server("read x; read y");
        let at = Instant::now();
        assert!(!trials.answers(&hangs, &[], here(), at + Duration::from_millis(200)));
        let held = Instant::now();
        assert!(held - at >= Duration::from_millis(200));
        assert!(!trials.answers(&hangs, &[], here(), soon()));
        assert!(matches!(trials.0["notes"], State::Runs(_)));
        trials.over("notes");
        assert!(
            !trials.answers(&server(ANSWERS), &[], here(), soon()),
            "too early"
        );
        assert!(held.elapsed() < Duration::from_secs(4), "it waited again");
        let long_ago = Instant::now()
            .checked_sub(AGAIN)
            .unwrap_or_else(|| panic!());
        trials.0.insert("notes".into(), State::Over(long_ago));
        while !trials.answers(&server(ANSWERS), &[], here(), soon()) {
            assert!(matches!(trials.0["notes"], State::Runs(_)));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn no_turn_waits_for_one_that_claude_was_connecting() {
        let mut trials = Trials::default();
        trials.slow("notes");
        let at = Instant::now();
        assert!(!trials.answers(&server("read x; read y"), &[], here(), soon()));
        assert!(at.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn claude_itself_tries_one_over_http_until_it_hangs() {
        let mut trials = Trials::default();
        let mut http = server("");
        http.transport = Transport::Http {
            url: "http://127.0.0.1:1/".into(),
        };
        assert!(trials.answers(&http, &[], here(), soon()));
        trials.over("notes");
        assert!(!trials.answers(&http, &[], here(), soon()));
    }

    #[test]
    fn one_whose_tools_do_not_come_is_not_connected() {
        let first =
            r#"read x; echo '{"id":1,"result":{"capabilities":{"tools":{}}}}'; read i; read t"#;
        let mut trials = Trials::default();
        let until = Instant::now() + Duration::from_millis(500);
        assert!(!trials.answers(&server(&format!("{first}; read x")), &[], here(), until));
        let mut trials = Trials::default();
        let whole = format!(
            r#"{first}; echo "$t" | grep -q tools/list && echo '{{"id":2,"result":{{}}}}'"#
        );
        assert!(trials.answers(&server(&whole), &[], here(), soon()));
    }

    #[test]
    fn one_starts_in_the_workspace() {
        let mut trials = Trials::default();
        let there = server(&format!("test \"$PWD\" = /usr && {{ {ANSWERS}; }}"));
        assert!(!trials.answers(&there, &[], here(), soon()));
        assert!(trials.answers(&there, &[], Path::new("/usr"), soon()));
    }

    #[test]
    fn one_that_fails_late_holds_one_turn_and_not_the_next() {
        let mut trials = Trials::default();
        let late = server("sleep 1.3");
        assert!(!trials.answers(&late, &[], here(), soon()));
        let at = Instant::now();
        assert!(!trials.answers(&late, &[], here(), soon()));
        assert!(at.elapsed() < Duration::from_secs(1), "it waited again");
    }

    #[test]
    fn a_trial_that_is_stopped_is_gone_and_a_later_turn_tries_again() {
        let mut trials = Trials::default();
        let mark = std::env::temp_dir().join(format!("trial-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let hangs = server(&format!(
            "read x; read y; sleep 0.3; echo > {}",
            mark.display()
        ));
        let soon_over = || Instant::now() + Duration::from_millis(200);
        assert!(!trials.answers(&hangs, &[], here(), soon_over()));
        trials.end();
        assert!(mark.exists(), "its server was not waited for");
        assert!(trials.0.is_empty());

        assert!(!trials.answers(&hangs, &[], here(), soon_over()));
        trials.stop();
        // Never a second one beside it.
        assert!(!trials.answers(&server(ANSWERS), &[], here(), soon()));
        assert!(matches!(&trials.0["notes"], State::Runs(run) if run.stopped));
        let limit = soon();
        while !trials.answers(&server(ANSWERS), &[], here(), soon()) {
            assert!(Instant::now() < limit, "not tried again");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_file(&mark).unwrap_or_else(|e| panic!("{e}"));
    }
}
