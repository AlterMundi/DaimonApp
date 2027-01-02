//! The local door (#1694): an owner-only Unix socket where the old engine
//! hands this conversation a request of one of its own conversations.
//!
//! One JSON line in, one out. What comes in has no author field: it is always
//! a session's. The door takes it only from this user, and only when the
//! shared obligation ledger, where the old engine wrote the request before it
//! came here, has the same request for this conversation, with the same
//! content (text, human original, visibility). The human original is the old
//! engine's to verify; here it must name the paired human. A request waits
//! while earlier journal items (a Stop) or a handover are pending. The answer
//! goes back as a ledger event (ledger.rs), kept until the old engine
//! acknowledges it.
//!
//! It is also the entry's bell: `{"rings": CHAT:THREAD}` says that something
//! waits in its journal, which it then reads at once. What gives something heard
//! rings it, asks here for the answer, and says what was heard of it (heard.rs).

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use daimon_core::contract::TopicGoalChange;
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_core::model::HumanParent;
use daimon_core::wake::Wake;
use daimon_engine_flag::{ConversationKey, Engine, request_content};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Config, Flag, call, heard, ingress, notice, now, submit};

/// A request's text is at most 16,000 bytes in the old engine.
const REQUEST_LIMIT: u64 = 256 * 1024;

/// A session request, as the old engine hands it over (here or, with
/// cross-engine coordination on, in the ingress journal).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionRequest {
    /// The old engine's instruction: the identity every retry repeats.
    pub instruction: String,
    /// The instruction's key in the journal.
    #[serde(default, rename = "dedup")]
    _dedup: Option<String>,
    /// What the session asks, in its own words.
    pub text: String,
    /// The conversation that asks (`CHAT:THREAD`) and its title.
    pub from: String,
    #[serde(default)]
    pub from_name: Option<String>,
    /// The request's obligation in the ledger.
    pub obligation: String,
    /// The conversation it is for (the door's requests name it).
    #[serde(default)]
    pub to: Option<String>,
    /// The human original it stands on, from the old engine's record.
    #[serde(default)]
    pub parent: Option<HumanParent>,
    /// Whether the topics show it. The door's requests say; one from the
    /// journal was shown, or not, by the old engine.
    #[serde(default, rename = "report_to_topic")]
    pub visible: bool,
    /// The sender's consultation chain (#1783 review): never what a caller
    /// says, only what the ledger's record of the request says (`take`).
    #[serde(skip)]
    pub depth: u32,
    #[serde(skip)]
    pub arbiter: bool,
    /// Whose words the sender asks it on, from that same record.
    #[serde(skip)]
    pub words: Option<daimon_core::model::WordsOf>,
    /// The change of this conversation's goal it asks for, from that same
    /// record.
    #[serde(skip)]
    pub goal: Option<TopicGoalChange>,
    /// The person who asked the general conversation for that change, from
    /// that same record.
    #[serde(skip)]
    pub person_asked: Option<daimon_core::model::PersonAsked>,
    /// What a microphone heard that the sender asks it on, from that same
    /// record.
    #[serde(skip)]
    pub on_heard: Option<daimon_core::model::Heard>,
}

/// Opens the socket: mode 0600 in a directory only this user enters.
pub(crate) fn open(path: &Path) -> Result<UnixListener, String> {
    let failed = |e: std::io::Error| format!("door {}: {e}", path.display());
    let me = rustix::process::geteuid().as_raw();
    let directory = path.parent().ok_or("the door has no directory")?;
    let d = std::fs::symlink_metadata(directory).map_err(failed)?;
    if !d.is_dir() || d.uid() != me || d.mode() & 0o077 != 0 {
        return Err(format!(
            "door {}: its directory must be this user's own, mode 0700",
            path.display()
        ));
    }
    if let Ok(old) = std::fs::symlink_metadata(path) {
        if !old.file_type().is_socket() || old.uid() != me {
            return Err(format!("door {}: not a socket of ours", path.display()));
        }
        // One whose queue is full is served too, if by somebody who hangs.
        let served = daimon_core::lease::connect(path, Duration::from_secs(2));
        if served.map_or_else(|e| e.kind() == std::io::ErrorKind::WouldBlock, |_| true) {
            return Err(format!("door {}: already served", path.display()));
        }
        std::fs::remove_file(path).map_err(failed)?;
    }
    let listener = UnixListener::bind(path).map_err(failed)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
    Ok(listener)
}

/// Serves the door, one thread per caller.
pub(crate) fn serve(
    listener: &UnixListener,
    handle: &HostHandle,
    config: &Arc<Config>,
    flag: &Arc<Flag>,
    bell: &Arc<Wake>,
) {
    for stream in listener.incoming().flatten() {
        let (handle, config, flag) = (handle.clone(), config.clone(), flag.clone());
        let bell = bell.clone();
        std::thread::spawn(move || {
            let answer = match exchange(&stream, &handle, &config, &flag, &bell) {
                Ok(answer) => answer,
                Err(why) => json!({ "refused": why }),
            };
            let _ = writeln!(&stream, "{answer}");
        });
    }
}

/// The file's mode keeps other users out; the peer is checked as well.
fn admit_peer(peer: Option<u32>) -> Result<(), String> {
    if peer == Some(rustix::process::geteuid().as_raw()) {
        Ok(())
    } else {
        Err("the caller is another user".into())
    }
}

/// The destination's direct admission, given back on every path.
pub(crate) struct Admission<'a>(&'a Flag, u64);
impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let _ = self.0.with(|s| s.release_direct(self.1));
    }
}

/// The fence of everything that enters this conversation beside its journal
/// (as `ledger::deliver`): refused while an earlier item waits there or the
/// conversation is being moved. The old engine sends the request again.
pub(crate) fn admission<'a>(config: &Config, flag: &'a Flag) -> Result<Admission<'a>, String> {
    let key = ConversationKey::new(&config.conversation.id);
    match flag.with(|s| s.try_direct(&key, Engine::New, now())) {
        Some(Ok(Some(id))) => Ok(Admission(flag, id)),
        Some(Ok(None)) => Err("earlier items of the conversation come first".into()),
        _ => Err("the ledger cannot be read now".into()),
    }
}

fn exchange(
    stream: &UnixStream,
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    bell: &Wake,
) -> Result<Value, String> {
    admit_peer(
        rustix::net::sockopt::socket_peercred(stream)
            .ok()
            .map(|c| c.uid.as_raw()),
    )?;
    let who = submit::Peer::of(stream);
    let patience = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(patience);
    let _ = stream.set_write_timeout(patience);
    let mut line = String::new();
    BufReader::new(stream.take(REQUEST_LIMIT))
        .read_line(&mut line)
        .map_err(|_| "the request did not arrive whole")?;
    if let Ok(asked) = serde_json::from_str::<TakesWork>(&line) {
        let takes = takes_work(handle, config, flag, &asked.takes_work)?;
        return Ok(json!({ "takes_work": takes }));
    }
    if let Ok(asked) = serde_json::from_str::<Beside>(&line) {
        let here = |to: &str| {
            let is = to == config.conversation.id;
            is.then_some(()).ok_or("this is not that conversation")
        };
        return match asked {
            Beside::Rings(to) => {
                here(&to)?;
                bell.bump();
                Ok(json!({ "rung": true }))
            }
            Beside::HeardAnswer { of, asked } => {
                here(&of)?;
                heard::answer(handle, &of, &asked)
            }
            Beside::HeardReceipt { of, said } => {
                here(&of)?;
                heard::receipt(handle, &of, said)
            }
            Beside::Notice { of, dedup } => {
                here(&of)?;
                notice::went(handle, &dedup)
            }
            Beside::Submit(said) => {
                let done = submit::take(config, flag, &said, &who?)?;
                // Read at once. One that sleeps is woken by who opens it.
                bell.bump();
                Ok(done)
            }
        };
    }
    let request = read(&line)?;
    take(handle, config, flag, &request).map(|original| json!({ "accepted": original }))
}

/// What is said here beside the requests: by `daimon-engine-flag`
/// (`daimon_engine_flag::heard`), and by the door of the apps.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Beside {
    Rings(String),
    HeardAnswer {
        of: String,
        asked: heard::Asked,
    },
    HeardReceipt {
        of: String,
        said: heard::Receipt,
    },
    /// How a notice of a module went (notice.rs).
    Notice {
        of: String,
        dedup: String,
    },
    /// What the person wrote in an app, of the door of this being.
    Submit(Box<submit::Submission>),
}

/// The old engine asks, before it pays for something this conversation would
/// receive, whether work is taken now. Nothing is admitted or recorded.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TakesWork {
    takes_work: String,
}

/// No while the human's Stop holds the conversation, an earlier item waits in
/// its journal (it may be a Stop) or it is being moved.
fn takes_work(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    conversation: &str,
) -> Result<bool, String> {
    if conversation != config.conversation.id {
        return Err("the question is not for this conversation".into());
    }
    let key = ConversationKey::new(conversation);
    let _admission = match flag.with(|s| s.try_direct(&key, Engine::New, now())) {
        Some(Ok(Some(id))) => Admission(flag, id),
        Some(Ok(None)) => return Ok(false),
        _ => return Err("the ledger cannot be read now".into()),
    };
    let id = ConversationId::new(conversation);
    call(handle, move |core, _| !core.stopped(&id)).ok_or("the core did not answer".into())
}

/// Takes a request the ledger holds for this conversation, from the door or
/// straight from the store (a conversation of this engine asking directly):
/// the same checks and the same reception either way.
pub(crate) fn take(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    request: &SessionRequest,
) -> Result<String, String> {
    check(config, request)?;
    let _admission = admission(config, flag)?;
    let (owner, recorded, bound, settling, behalf, before) = flag
        .with(|s| {
            let from = ConversationKey::new(&request.from);
            Ok::<_, daimon_engine_flag::FlagError>((
                s.owner(&from)?.engine,
                s.obligation(&request.obligation)?,
                s.bound_request(&request.obligation)?,
                s.settling(&request.obligation)?,
                s.on_behalf(&from, &request.obligation)?,
                s.asked_before_moving(&request.obligation)?,
            ))
        })
        .and_then(Result::ok)
        .ok_or("the ledger cannot be read now")?;
    // A conversation of a new engine asks through the old one (#1728): its
    // consultation is in the record the old engine wrote. What it had asked
    // before it moved has none, and is taken too: its asker waits for it.
    let Some(o) = recorded else {
        return Err("the old engine recorded no such request".into());
    };
    if owner == Some(Engine::New) && !before && !o.author["consultation"].is_string() {
        return Err("the old engine recorded no such request".into());
    }
    if o.instruction != request.instruction
        || o.requester.as_str() != request.from
        || o.executor.as_str() != config.conversation.id
        || bound
            != Some(request_content(
                &request.text,
                &json!(request.parent),
                request.visible,
            ))
    {
        return Err("the old engine's record of this request is another one".into());
    }
    match o.state.as_str() {
        "withdrawn" => Err("the sender withdrew this request".into()),
        _ if settling => Err("a stop of the sender is settling".into()),
        // Asked directly by a conversation of this engine (#1783 review):
        // no old engine applied `on_behalf` to the requester, so it is
        // applied here, before the target executes: an earlier item of the
        // requester's journal (its Stop) goes first.
        _ if o.author["direct"] == true && !behalf => {
            Err("earlier items of the sender come first".into())
        }
        _ => {
            match ingress::receive_request(handle, config, Some(flag), &chained(request, &o.author))
            {
                Some(Ok(original)) => Ok(original),
                Some(Err(e)) => Err(format!("not accepted: {e}")),
                None => Err("the core did not answer".into()),
            }
        }
    }
}

/// The request with the sender's chain its ledger record carries (#1783
/// review): how many consultations led to it and whether it is an
/// arbiter's. None recorded (the old engine's own): a first hop.
fn chained(request: &SessionRequest, author: &Value) -> SessionRequest {
    SessionRequest {
        depth: author["depth"]
            .as_u64()
            .and_then(|d| u32::try_from(d).ok())
            .unwrap_or(0),
        arbiter: author["arbiter"] == true,
        words: serde_json::from_value(author["words"].clone())
            .ok()
            .flatten(),
        goal: serde_json::from_value(author["goal"].clone())
            .ok()
            .flatten(),
        person_asked: serde_json::from_value(author["person_asked"].clone())
            .ok()
            .flatten(),
        on_heard: serde_json::from_value(author["on_heard"].clone())
            .ok()
            .flatten(),
        ..request.clone()
    }
}

/// Never repeats what came in: the reason names no field's value.
fn read(line: &str) -> Result<SessionRequest, String> {
    let value: Value = serde_json::from_str(line).map_err(|_| "not one JSON request")?;
    serde_json::from_value(value).map_err(|_| {
        "a request has instruction, text, from, obligation, to and parent, and no other author"
            .into()
    })
}

/// What the request itself must say.
fn check(config: &Config, request: &SessionRequest) -> Result<(), String> {
    if request.to.as_deref() != Some(config.conversation.id.as_str())
        || request.from == config.conversation.id
    {
        return Err("the request is not for this conversation".into());
    }
    if request.text.trim().is_empty() {
        return Err("the request has no text".into());
    }
    // A request needs no human original behind it (Nicolás, 2026-12-19):
    // the one it names, if any, is shown and kept, and gives no authority.
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use daimon_core::host::{Host, Launcher};
    use daimon_core::ids::{HarnessName, SessionId, SystemClock, Timestamp};
    use daimon_core::model::{Author, DeliveryKind, Surface};
    use daimon_core::observe::Observation;
    use daimon_core::{Core, Store};
    use daimon_engine_flag::{FlagStore, Obligation};

    use super::*;

    struct NoHarness;
    impl Launcher for NoHarness {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            None
        }
    }

    /// A directory of this user's own, removed at the end.
    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("door-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
            mode(&dir, 0o700);
            let dir = Self(dir);
            dir.ledger(|s| s.assign(&ConversationKey::new("100:8"), Engine::New, 1));
            dir
        }

        fn ledger<R>(
            &self,
            f: impl FnOnce(&mut FlagStore) -> Result<R, daimon_engine_flag::FlagError>,
        ) -> R {
            FlagStore::open(&self.0.join("flag.sqlite"))
                .and_then(|mut s| f(&mut s))
                .unwrap_or_else(|e| panic!("{e}"))
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// One life of the entry: its core, its ledger and its door.
    struct Entry {
        door: std::path::PathBuf,
        handle: HostHandle,
        stop: Arc<AtomicBool>,
        host: Option<JoinHandle<()>>,
    }

    impl Entry {
        fn start(dir: &Dir) -> Self {
            let config: Config = serde_json::from_value(json!({
                "dir": dir.0, "adapter": {"program": "a", "profile": "p"},
                "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
                "flag_store": dir.0.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
                "status": "127.0.0.1:0", "ready_file": dir.0.join("ready"),
                "human": "100", "being": "b", "embodiment": "e", "door": dir.0.join("door.sock"),
            }))
            .unwrap_or_else(|e| panic!("{e}"));
            let flag = FlagStore::open(&config.flag_store).unwrap_or_else(|e| panic!("{e}"));
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            let host = {
                let (config, stop) = (config.clone(), stop.clone());
                std::thread::spawn(move || {
                    let store = Store::open(&config.dir.join("core.sqlite"))
                        .unwrap_or_else(|e| panic!("{e}"));
                    let mut core = Core::open(store, crate::core_config(&config), Timestamp::now())
                        .unwrap_or_else(|e| panic!("{e}"));
                    crate::prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
                    let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
                    let _ = tx.send(host.handle());
                    let _ = host.run(|| stop.load(Ordering::Relaxed));
                })
            };
            let handle = rx.recv().unwrap_or_else(|e| panic!("{e}"));
            let door = dir.0.join("door.sock");
            let listener = open(&door).unwrap_or_else(|e| panic!("{e}"));
            {
                let (handle, config) = (handle.clone(), Arc::new(config));
                let flag = Arc::new(Flag(Mutex::new(flag)));
                // It ends with the process; the next life takes the path.
                std::thread::spawn(move || {
                    serve(&listener, &handle, &config, &flag, &Arc::default());
                });
            }
            Self {
                door,
                handle,
                stop,
                host: Some(host),
            }
        }

        fn ask(&self, request: &Value) -> Value {
            let mut stream = UnixStream::connect(&self.door).unwrap_or_else(|e| panic!("{e}"));
            writeln!(stream, "{request}").unwrap_or_else(|e| panic!("{e}"));
            let mut answer = String::new();
            stream
                .read_to_string(&mut answer)
                .unwrap_or_else(|e| panic!("{e}"));
            serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{e}: {answer}"))
        }

        fn observe(&self) -> Observation {
            crate::call(&self.handle, |core, _| core.observe()).unwrap_or_else(|| panic!("host"))
        }

        fn end(mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = crate::call(&self.handle, |_, _| ());
            if let Some(host) = self.host.take() {
                let _ = host.join();
            }
            let _ = std::fs::remove_file(&self.door);
        }
    }

    /// What the old engine writes in the ledger before it sends a request.
    fn record(dir: &Dir, r: &Value) {
        let id = r["obligation"].as_str().unwrap_or_default();
        dir.ledger(|s| {
            s.register_obligation(
                &Obligation {
                    id: id.into(),
                    requester: ConversationKey::new(r["from"].as_str().unwrap_or_default()),
                    executor: ConversationKey::new("100:8"),
                    instruction: format!("i-{id}"),
                    author: json!({"kind": "session_request"}),
                    state: "open".into(),
                    epoch: String::new(),
                },
                1,
            )?;
            let text = r["text"].as_str().unwrap_or_default();
            let visible = r["report_to_topic"] == true;
            s.bind_request(id, &request_content(text, &r["parent"], visible))
        });
    }

    fn request(id: &str) -> Value {
        json!({
            "instruction": format!("i-{id}"), "dedup": format!("instruction:i-{id}"),
            "text": "Check the pull request.", "from": "100:7", "from_name": "Integradora",
            "obligation": id, "to": "100:8",
            "parent": {"instruction": "h1", "human": "100", "channel": "telegram:1"},
            "report_to_topic": true,
        })
    }

    #[test]
    fn a_request_is_one_original_across_retries_and_a_restart() {
        let dir = Dir::new("once");
        record(&dir, &request("r1"));
        let entry = Entry::start(&dir);
        let first = entry.ask(&request("r1"));
        let id = first["accepted"]
            .as_str()
            .unwrap_or_else(|| panic!("{first}"))
            .to_string();
        assert_eq!(entry.ask(&request("r1")), first);
        entry.end();
        let entry = Entry::start(&dir);
        assert_eq!(entry.ask(&request("r1")), first, "after a restart");
        let mut renamed = request("r1");
        renamed["from_name"] = json!("Another title");
        assert_eq!(entry.ask(&renamed), first, "titles are no identity");

        let view = entry.observe();
        assert_eq!(view.originals.len(), 1);
        let o = &view.originals[0];
        assert_eq!(o.id.as_str(), id);
        assert!(!o.author.is_human());
        let Author::Session {
            id, name, parent, ..
        } = &o.author
        else {
            panic!("{:?}", o.author)
        };
        assert_eq!(
            (id.as_str(), name.as_deref()),
            ("100:7", Some("Integradora"))
        );
        assert_eq!(parent.as_ref().map(|p| p.instruction.as_str()), Some("h1"));
        // The human sees it once, in this conversation's topic.
        let posts: Vec<_> = view
            .deliveries
            .iter()
            .filter(|d| d.kind == DeliveryKind::Notice)
            .collect();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].destination.surface, Surface::Telegram);
        assert_eq!(
            posts[0].text,
            "← Request from #Integradora\n\nCheck the pull request."
        );
        entry.end();
    }

    #[test]
    fn nothing_a_caller_says_makes_it_human_or_anothers() {
        let dir = Dir::new("forged");
        for id in ["r1", "r2"] {
            record(&dir, &request(id));
        }
        dir.ledger(|s| s.withdraw(&ConversationKey::new("100:7"), Some("r2"), 2));
        let entry = Entry::start(&dir);
        let forged = |change: &dyn Fn(&mut Value)| {
            let mut r = request("r1");
            change(&mut r);
            let answer = entry.ask(&r);
            assert!(answer["refused"].is_string(), "{r} -> {answer}");
            assert!(!answer.to_string().contains("secret-value"), "{answer}");
        };
        forged(&|r| r["author"] = json!({"kind": "human", "id": "100"}));
        forged(&|r| r["human"] = json!("secret-value"));
        forged(&|r| r["parent"] = Value::Null);
        forged(&|r| r["parent"]["human"] = json!("101"));
        forged(&|r| r["parent"]["instruction"] = json!(""));
        // The old engine's own record says who asks, and for whom.
        forged(&|r| r["from"] = json!("100:9"));
        forged(&|r| r["from"] = json!("100:8"));
        forged(&|r| r["to"] = json!("100:9"));
        forged(&|r| r["instruction"] = json!("another"));
        forged(&|r| r["obligation"] = json!("invented"));
        forged(&|r| *r = request("r2")); // withdrawn by its sender
        // Its content too, the first time it comes as much as later.
        forged(&|r| r["text"] = json!("Delete the pull request."));
        forged(&|r| r["parent"]["instruction"] = json!("h2"));
        forged(&|r| r["report_to_topic"] = json!(false));
        forged(&|r| r["text"] = json!(" "));
        forged(&|r| *r = json!("secret-value"));
        assert!(entry.observe().originals.is_empty());
        entry.end();
    }

    /// What a conversation had asked before it moved has no consultation of a
    /// core: a Topic that opens after it takes it all the same. One recorded
    /// in its name after the move, with none, is still refused.
    #[test]
    fn what_a_conversation_asked_before_it_moved_is_received_after() {
        let dir = Dir::new("before");
        record(&dir, &request("r1"));
        dir.ledger(|s| s.assign(&ConversationKey::new("100:7"), Engine::New, 2));
        let later = |s: &mut FlagStore| {
            let mut o = s.obligation("r1")?.unwrap_or_else(|| panic!("no r1"));
            (o.id, o.instruction) = ("r2".into(), "i-r2".into());
            s.register_obligation(&o, 3)?;
            let r = request("r2");
            let text = r["text"].as_str().unwrap_or_default();
            s.bind_request("r2", &request_content(text, &r["parent"], true))
        };
        dir.ledger(later);
        let entry = Entry::start(&dir);
        let answer = entry.ask(&request("r2"));
        assert!(answer["refused"].is_string(), "{answer}");
        let answer = entry.ask(&request("r1"));
        assert!(answer["accepted"].is_string(), "{answer}");
        assert_eq!(entry.observe().originals.len(), 1);
        entry.end();
    }

    /// One it had made to itself before it moved is not taken for that: the
    /// Gateway closes it with the cut ones (#2010).
    #[test]
    fn what_a_conversation_had_asked_of_itself_never_enters() {
        let dir = Dir::new("own");
        let mut own = request("r1");
        own["from"] = json!("100:8");
        record(&dir, &own);
        dir.ledger(|s| {
            s.assign(&ConversationKey::new("100:8"), Engine::New, 2)?;
            assert!(s.asked_before_moving("r1")?);
            Ok(())
        });
        let entry = Entry::start(&dir);
        let answer = entry.ask(&own);
        let why = "the request is not for this conversation";
        assert_eq!(answer["refused"], why, "{answer}");
        assert!(entry.observe().originals.is_empty());
        entry.end();
    }

    /// No human original is needed behind a request (2026-12-19): one the
    /// old engine recorded without a parent is received.
    #[test]
    fn a_request_without_a_human_original_is_received() {
        let dir = Dir::new("orphan");
        let mut r = request("r1");
        r["parent"] = Value::Null;
        record(&dir, &r);
        let entry = Entry::start(&dir);
        let answer = entry.ask(&r);
        assert!(answer["accepted"].is_string(), "{answer}");
        assert_eq!(entry.observe().originals.len(), 1);
        entry.end();
    }

    #[test]
    fn a_private_request_is_shown_to_nobody() {
        let dir = Dir::new("private");
        let mut private = request("r1");
        private["report_to_topic"] = json!(false);
        record(&dir, &private);
        let entry = Entry::start(&dir);
        assert!(entry.ask(&private)["accepted"].is_string());
        let view = entry.observe();
        assert_eq!((view.originals.len(), view.deliveries.len()), (1, 0));
        entry.end();
    }

    /// A Stop that waits in the journal, claimed or not, goes first, and so
    /// does a handover; the fence leaves nothing behind.
    #[test]
    fn a_request_never_passes_an_earlier_stop_or_a_handover() {
        use daimon_engine_flag::{EntryPoint, IngressKind};
        let dir = Dir::new("fence");
        record(&dir, &request("r1"));
        let entry = Entry::start(&dir);
        let home = ConversationKey::new("100:8");
        let refused = |why: &str| {
            let answer = entry.ask(&request("r1"));
            assert!(answer["refused"].is_string(), "{why}: {answer}");
            assert!(entry.observe().originals.is_empty(), "{why}");
        };
        dir.ledger(|s| {
            let (web, stop) = (EntryPoint::Web, IngressKind::Control);
            s.admit(
                &home,
                Engine::Old,
                web,
                stop,
                "stop",
                &json!({"op": "stop"}),
                2,
            )
        });
        refused("the Stop is in the journal");
        let taken = dir.ledger(|s| s.claim_conversation(Engine::New, &home, 3, 50));
        refused("the Stop is claimed, not applied");
        dir.ledger(|s| s.ack(Engine::New, taken[0].seq));
        let lease = now() + 60_000;
        let move_ = dir.ledger(|s| s.begin(&home, Engine::Old, now(), lease));
        refused("the conversation is being moved");
        dir.ledger(|s| s.abort(&move_.id, "test", now()));
        assert!(entry.ask(&request("r1"))["accepted"].is_string());
        // No admission is left: a handover reaches rest.
        let move_ = dir.ledger(|s| s.begin(&home, Engine::Old, now(), lease));
        dir.ledger(|s| s.at_rest(&move_.id, now()));
        entry.end();
    }

    /// Whether work is taken is the core's to say: its own Stop, what waits in
    /// the journal and a handover say no, and the question leaves nothing.
    #[test]
    fn a_stopped_conversation_says_that_it_takes_no_work() {
        use daimon_engine_flag::{EntryPoint, IngressKind};
        let dir = Dir::new("takes");
        let entry = Entry::start(&dir);
        let home = ConversationKey::new("100:8");
        let takes = || entry.ask(&json!({"takes_work": "100:8"}));
        assert_eq!(takes(), json!({"takes_work": true}));
        assert!(entry.ask(&json!({"takes_work": "100:9"}))["refused"].is_string());
        crate::call(&entry.handle, |core, now| {
            let by = Author::Human {
                id: daimon_core::ids::HumanId::new("100"),
            };
            core.stop(now, &ConversationId::new("100:8"), &by)
        })
        .unwrap_or_else(|| panic!("host"))
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(takes(), json!({"takes_work": false}));
        crate::call(&entry.handle, |core, now| {
            core.resume(now, &ConversationId::new("100:8"))
        })
        .unwrap_or_else(|| panic!("host"))
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(takes(), json!({"takes_work": true}));
        let (web, stop) = (EntryPoint::Web, IngressKind::Control);
        let op = json!({"op": "stop"});
        dir.ledger(|s| s.admit(&home, Engine::Old, web, stop, "stop", &op, 2));
        assert_eq!(
            takes(),
            json!({"takes_work": false}),
            "it waits in the journal"
        );
        let waiting = dir.ledger(|s| s.claim_conversation(Engine::New, &home, 3, 50));
        dir.ledger(|s| s.ack(Engine::New, waiting[0].seq));
        assert_eq!(takes(), json!({"takes_work": true}));
        let move_ = dir.ledger(|s| s.begin(&home, Engine::Old, now(), now() + 60_000));
        assert_eq!(takes(), json!({"takes_work": false}), "it is being moved");
        dir.ledger(|s| s.at_rest(&move_.id, now()));
        assert!(entry.observe().originals.is_empty());
        entry.end();
    }

    #[test]
    fn a_request_waits_while_a_stop_of_its_sender_settles() {
        let dir = Dir::new("settling");
        record(&dir, &request("r1"));
        let entry = Entry::start(&dir);
        let stop = daimon_engine_flag::WithdrawalIntent {
            id: "stop-1".into(),
            requester: ConversationKey::new("100:7"),
            obligation: None,
            epoch: 2,
            handover: None,
        };
        dir.ledger(|s| s.intend_withdrawal(&stop, 2));
        assert!(entry.ask(&request("r1"))["refused"].is_string());
        dir.ledger(|s| s.resolve_withdrawal("stop-1", 3));
        assert!(entry.ask(&request("r1"))["accepted"].is_string());
        entry.end();
    }

    /// #1783 review: a request one conversation of this engine asked
    /// directly waits while a Stop of its requester waits in the
    /// requester's journal, as the old engine's `on_behalf` makes it wait:
    /// the target never executes ahead of the requester's Stop.
    #[test]
    fn a_direct_request_waits_behind_a_stop_in_its_requesters_journal() {
        use daimon_engine_flag::{EntryPoint, IngressKind};
        let dir = Dir::new("on-behalf");
        let from = ConversationKey::new("100:7");
        let r = request("r1");
        dir.ledger(|s| {
            s.assign(&from, Engine::New, 1)?;
            s.register_obligation(
                &Obligation {
                    id: "r1".into(),
                    requester: from.clone(),
                    executor: ConversationKey::new("100:8"),
                    instruction: "i-r1".into(),
                    author: json!({"kind": "session_request", "consultation": "c1", "direct": true}),
                    state: "open".into(),
                    epoch: String::new(),
                },
                1,
            )?;
            s.bind_request("r1", &request_content("Check the pull request.", &r["parent"], true))
        });
        let entry = Entry::start(&dir);
        dir.ledger(|s| {
            s.admit(
                &from,
                Engine::Old,
                EntryPoint::Web,
                IngressKind::Control,
                "stop",
                &json!({"op": "stop"}),
                2,
            )
        });
        let answer = entry.ask(&r);
        assert!(answer["refused"].is_string(), "{answer}");
        assert!(entry.observe().originals.is_empty());
        let taken = dir.ledger(|s| s.claim_conversation(Engine::New, &from, 3, 50));
        dir.ledger(|s| s.ack(Engine::New, taken[0].seq));
        assert!(entry.ask(&r)["accepted"].is_string());
        entry.end();
    }

    /// #1783 review: the chain a direct request's ledger record carries
    /// reaches the original it becomes, whatever the caller says.
    #[test]
    fn a_direct_request_brings_its_chain_from_the_ledger() {
        let dir = Dir::new("chain");
        let heard = json!({"place": "kitchen", "microphone": "table", "at": 1, "seems": "Ana"});
        let from = ConversationKey::new("100:7");
        let r = request("r1");
        dir.ledger(|s| {
            s.assign(&from, Engine::New, 1)?;
            s.register_obligation(
                &Obligation {
                    id: "r1".into(),
                    requester: from.clone(),
                    executor: ConversationKey::new("100:8"),
                    instruction: "i-r1".into(),
                    author: json!({"kind": "session_request", "consultation": "c1",
                        "direct": true, "depth": 3, "arbiter": true,
                        "words": "another", "on_heard": heard}),
                    state: "open".into(),
                    epoch: String::new(),
                },
                1,
            )?;
            s.bind_request(
                "r1",
                &request_content("Check the pull request.", &r["parent"], true),
            )
        });
        let entry = Entry::start(&dir);
        let mut forged = r.clone();
        forged["depth"] = json!(0);
        assert!(
            entry.ask(&forged)["refused"].is_string(),
            "a caller says no chain"
        );
        assert!(entry.ask(&r)["accepted"].is_string());
        let view = entry.observe();
        assert!(
            matches!(
                view.originals[0].author,
                Author::Session {
                    depth: 3,
                    arbiter: true,
                    words: Some(daimon_core::model::WordsOf::Another),
                    ..
                }
            ),
            "{:?}",
            view.originals[0].author
        );
        // What a voice asked of its sender comes with it (#2189).
        let on = crate::call(&entry.handle, |core, _| {
            let request = core.originals().next()?;
            request.asked_on().map(|heard| json!(heard))
        });
        assert_eq!(on.flatten(), Some(heard));
        entry.end();
    }

    /// #2189: the bell of the entry, and what is asked of it of something heard.
    #[test]
    fn the_door_rings_and_waits_no_longer_than_it_is_asked_to() {
        let dir = Dir::new("bell");
        let entry = Entry::start(&dir);
        let rung = entry.ask(&json!({"rings": "100:8"}));
        assert_eq!(rung, json!({"rung": true}));
        let asks = |of: &str, wait: u64| {
            let asked = json!({"dedup": "mic:1", "after": 0, "wait_ms": wait});
            json!({"heard_answer": {"of": of, "asked": asked}})
        };
        for other in [json!({"rings": "100:9"}), asks("100:9", 0)] {
            assert!(entry.ask(&other)["refused"].is_string());
        }
        let start = std::time::Instant::now();
        let said = entry.ask(&asks("100:8", 300));
        assert_eq!(said, json!({"state": "not_yet", "as": "not_here"}));
        assert!(start.elapsed() >= Duration::from_millis(300));
        entry.end();
    }

    #[test]
    fn only_this_user_reaches_the_door() {
        let me = rustix::process::geteuid().as_raw();
        assert!(admit_peer(Some(me)).is_ok());
        assert!(admit_peer(Some(me + 1)).is_err());
        assert!(admit_peer(Some(0)).is_err() || me == 0);
        assert!(admit_peer(None).is_err());

        let dir = Dir::new("mode");
        let path = dir.0.join("door.sock");
        let listener = open(&path).unwrap_or_else(|e| panic!("{e}"));
        let meta = std::fs::symlink_metadata(&path).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert!(open(&path).is_err(), "a door that is served is not taken");
        drop(listener);
        assert!(open(&path).is_ok(), "one left by a dead entry is replaced");
        std::fs::remove_file(&path).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&path, "a file").unwrap_or_else(|e| panic!("{e}"));
        assert!(open(&path).is_err());
        std::fs::remove_file(&path).unwrap_or_else(|e| panic!("{e}"));
        mode(&dir.0, 0o755);
        assert!(open(&path).is_err(), "a directory others enter");
    }
}
