//! Whether this worker, or its harness, can end with nothing cut or lost
//! (contract 1.27, `rest`): the entry would cross to another release or start
//! it again, or the session moves. Asked once, answered once, by what the
//! harness says of itself and by the processes below this one, which it need
//! not know of (a command left behind by a shell).

use std::path::{Path, PathBuf};

use daimon_core::process::ProcessId;

use super::{AdapterEvent, Backend, Driver, Duration, Instant, Kit, Runs};

/// A harness says that it is idle a moment after its result, and its last
/// helpers end then: work is told once it lasted this long.
const SETTLE: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
pub(super) struct Asked {
    since: Instant,
    looked: Option<Instant>,
}

impl Asked {
    pub fn now() -> Self {
        Self {
            since: Instant::now(),
            looked: None,
        }
    }
}

impl<B: Backend> Driver<B> {
    pub(super) fn rests_due(&mut self) {
        let Some(asked) = self.asked_rest.as_mut() else {
            return;
        };
        if asked.looked.is_some_and(|at| at.elapsed() < LOOK) {
            return;
        }
        asked.looked = Some(Instant::now());
        let settled = asked.since.elapsed() >= SETTLE;
        let runs = self.runs_now();
        if runs.is_none() || settled {
            self.asked_rest = None;
            Kit::emit(&AdapterEvent::Rests { runs });
        }
    }

    /// The same, for what ends the harness here and now (a move): with
    /// nothing in between, and all that it says meanwhile taken first.
    pub(super) fn still_runs(&mut self) -> Option<String> {
        let since = Instant::now();
        loop {
            let runs = self.runs_now()?;
            if since.elapsed() >= SETTLE {
                return Some(runs);
            }
            // What it says meanwhile is read, and stays in order.
            let _ = self.kit.wait_msg(LOOK, |_| false, |_| false);
        }
    }

    fn runs_now(&mut self) -> Option<String> {
        let _ = self.dispatch_left();
        let of_harness = self.b.runs(&mut self.kit);
        let spoke = self.dispatch_left();
        self.at_work(of_harness, spoke)
    }

    /// What the end of this worker would cut or lose now.
    fn at_work(&self, mut of_harness: Runs, spoke: bool) -> Option<String> {
        // One that was only prepared, or taken back since, was given to nobody.
        if self.turn.as_ref().is_some_and(|a| a.committed) {
            return Some("a turn that has not ended".into());
        }
        if self.outside || !self.tools.is_empty() {
            return Some("a turn that the harness opened by itself".into());
        }
        if of_harness.background.is_empty() {
            let known = self.background.iter().map(|t| t.what.clone());
            of_harness.background.extend(known);
        }
        if of_harness.works.is_some() || !of_harness.background.is_empty() {
            return of_harness.still(self.left_running());
        }
        let waits = self.hook.is_some() || self.asking.is_some() || !self.calls.is_empty();
        if waits || self.restoring.is_some() || self.taking.is_some() || !self.asked.is_empty() {
            return Some("a question of the harness that has no answer yet".into());
        }
        if self.unsaved.is_some() {
            return Some("the journal, which could not be written yet".into());
        }
        if spoke {
            return Some("a harness that is still telling what it does".into());
        }
        of_harness.still(self.left_running())
    }

    pub(super) fn left_running(&self) -> std::io::Result<Vec<String>> {
        let own = |exe: &Path| self.b.runs_program(&self.kit, exe);
        self.kit.left_running(self.b.bridged(&self.kit), own)
    }
}

/// A process below this one.
struct Below {
    pid: u32,
    start: u64,
    exe: PathBuf,
    line: Vec<String>,
}

impl Below {
    /// None: it ended meanwhile.
    fn read(id: &ProcessId) -> std::io::Result<Option<Self>> {
        let at = |what: &str| format!("/proc/{}/{what}", id.pid);
        let read =
            std::fs::read_link(at("exe")).and_then(|exe| Ok((exe, std::fs::read(at("cmdline"))?)));
        match read {
            Ok((exe, line)) => {
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches('\0').split('\0');
                Ok(Some(Self {
                    pid: id.pid,
                    start: id.start,
                    exe,
                    line: line.map(String::from).collect(),
                }))
            }
            Err(_) if !id.runs() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// By its program alone: arguments may hold anything.
    fn name(&self) -> String {
        let file = self.exe.file_name().unwrap_or_default().to_string_lossy();
        format!("{file} (process {})", self.pid)
    }
}

/// A build cache that a command starts for every later one of this user, and
/// that starts again by itself.
const SHARED: &str = "sccache";

impl Kit {
    /// The processes that end with this worker and are neither the harness,
    /// a program it runs for itself (`own`), a helper of this adapter nor an MCP
    /// server.
    ///
    /// # Errors
    /// The processes cannot be seen.
    pub fn left_running(
        &self,
        bridged: bool,
        own: impl Fn(&Path) -> bool,
    ) -> std::io::Result<Vec<String>> {
        let this = std::env::current_exe()?;
        let Some(root) = ProcessId::own()? else {
            return Err(std::io::Error::other("this process is not there"));
        };
        let listed = root.children_below()?;
        let below = |parent: u32| -> std::io::Result<Vec<Below>> {
            let ids = listed.iter().filter(|(_, of)| *of == parent);
            let read = ids.filter_map(|(id, _)| Below::read(id).transpose());
            let mut read = read.collect::<std::io::Result<Vec<_>>>()?;
            read.sort_by_key(|p| (p.start, p.pid));
            Ok(read)
        };
        let mut found = Vec::new();
        // What this process started itself: harnesses, behind a supervisor
        // or not. Under one, the first is the harness; whatever else is there
        // lost its own parent.
        let mut harness = Vec::new();
        for p in below(root.pid)? {
            if p.exe == this && p.line.get(1).is_some_and(|a| a == "--supervise") {
                let mut kept = below(p.pid)?.into_iter();
                harness.extend(kept.next());
                found.extend(kept.filter(|p| !p.exe.ends_with(SHARED)));
            } else if p.exe != this {
                harness.push(p);
            }
        }
        let mut harness: Vec<_> = harness.into_iter().map(|p| (p, bridged)).collect();
        while let Some((parent, bridge)) = harness.pop() {
            for p in below(parent.pid)? {
                if bridge || p.exe == parent.exe || own(&p.exe) {
                    harness.push((p, false));
                } else if p.exe != this && !self.is_server(&p.line) && !p.exe.ends_with(SHARED) {
                    found.push(p);
                }
            }
        }
        Ok(found.iter().map(Below::name).collect())
    }

    /// A server that the harness runs by its own definition, one of the
    /// owner's list.
    fn is_server(&self, line: &[String]) -> bool {
        self.their_servers.iter().any(|s| line.ends_with(s))
    }
}
