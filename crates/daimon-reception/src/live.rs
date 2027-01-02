//! What is so now in the being (`daimon_client::live`): kept in the memory of this
//! door, and nowhere else. No store, log or history has it, and a door that begins
//! again knows nothing of it.
//!
//! The apps say it with their grant. The modules of the house read it in a socket of
//! this user, in the folder of the door: they get all that is so at once and at each
//! change, and nobody waits for them.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use daimon_client::live::{
    ENDED_MS, Ended, How, IN_A_SECOND, Item, KINDS, LASTS_MS, Live, Read, State, Who, Write,
};
use daimon_client::v1::OriginalId;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, watch};

/// The name of the socket, in the folder of the door.
const SOCKET: &str = "live.sock";
/// How many an app may have at once. The person has one microphone; the others are
/// those that just ended.
const OF_ONE: usize = 16;
/// How many modules read at once.
const READERS: usize = 8;
/// How long a module has to say what it reads, and to take a line.
const HAND: Duration = Duration::from_secs(5);
/// The longest name that one has.
const NAME: usize = 64;

/// Why one is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Not {
    /// What it says cannot be.
    Wrong,
    /// Something newer was said of it, or its end.
    Old,
    /// It is said too often, or there are too many.
    Much,
}

/// One that is so, and when it was said lately.
#[derive(Debug)]
struct Kept {
    item: Item,
    lately: VecDeque<u64>,
}

/// All that is so: by its kind, who says it and which one it is.
type All = BTreeMap<(&'static str, String, String), Kept>;

#[derive(Debug, Clone)]
pub(crate) struct Lives {
    all: Arc<Mutex<All>>,
    moved: watch::Sender<()>,
}

/// What is known of who says it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Source<'a> {
    /// As the door tells one from another.
    pub(crate) id: &'a str,
    /// What it is, as the person accepted it.
    pub(crate) device: &'a str,
}

/// Now, in milliseconds since 1970.
pub(crate) fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |t| u64::try_from(t.as_millis()).unwrap_or(u64::MAX))
}

impl Lives {
    pub(crate) fn new() -> Self {
        Self {
            all: Arc::default(),
            moved: watch::channel(()).0,
        }
    }

    fn all(&self, now: u64) -> MutexGuard<'_, All> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, kept| kept.item.until > now);
        all
    }

    /// An app says one. If it ended now as a message, which one: its words come later.
    pub(crate) fn say(
        &self,
        of: Source<'_>,
        what: Write,
        now: u64,
    ) -> Result<Option<OriginalId>, Not> {
        let named = |name: &str| !name.is_empty() && name.len() <= NAME;
        if !named(&what.id) || !named(&what.boot) {
            return Err(Not::Wrong);
        }
        let State::Dictating(said) = what.state;
        let mut all = self.all(now);
        let key = (
            daimon_client::live::DICTATING,
            of.id.to_owned(),
            what.id.clone(),
        );
        let was = all.get(&key);
        let same = was.filter(|was| was.item.boot == what.boot);
        if let Some(same) = same
            && (same.item.ended.is_some() || same.item.revision >= what.revision)
        {
            return Err(Not::Old);
        }
        let mut lately = was.map(|was| was.lately.clone()).unwrap_or_default();
        lately.retain(|at| now.saturating_sub(*at) < 1_000);
        let of_it = all.keys().filter(|(_, source, _)| source == of.id).count();
        if lately.len() >= IN_A_SECOND || was.is_none() && of_it >= OF_ONE {
            return Err(Not::Much);
        }
        lately.push_back(now);
        // the first time that it was said is the nearest to when it was
        let opened_at = same.map_or_else(
            || now.saturating_sub(said.opened_ago_ms),
            |same| same.item.opened_at,
        );
        let (mut original, mut lasts) = (None, LASTS_MS);
        let ended = said.ended.map(|end| {
            (original, lasts) = (end.original, ENDED_MS);
            Ended {
                how: end.how,
                closed_at: now.saturating_sub(end.closed_ago_ms).max(opened_at),
                // without its message nobody finds them: who waits is told so
                text: (end.how == How::Sent && original.is_none()).then(String::new),
            }
        });
        let item = Item {
            kind: key.0.into(),
            id: what.id,
            source: of.id.into(),
            scope: "being".into(),
            boot: what.boot,
            revision: what.revision,
            until: now + lasts,
            device: match of.device {
                "phone" | "tablet" => "phone".into(),
                _ => "computer".into(),
            },
            opened_at,
            ended,
        };
        all.insert(key, Kept { item, lately });
        drop(all);
        self.moved.send_replace(());
        Ok(original)
    }

    /// The words of the message that one went as.
    pub(crate) fn has_words(&self, source: &str, id: &str, boot: &str, words: String, now: u64) {
        let mut all = self.all(now);
        let key = (
            daimon_client::live::DICTATING,
            source.to_owned(),
            id.to_owned(),
        );
        let Some(kept) = all.get_mut(&key).filter(|kept| kept.item.boot == boot) else {
            return;
        };
        if let Some(ended) = kept.item.ended.as_mut().filter(|e| e.text.is_none()) {
            ended.text = Some(words);
            kept.item.revision += 1;
            kept.item.until = now + ENDED_MS;
            drop(all);
            self.moved.send_replace(());
        }
    }

    /// All that is so of these kinds.
    fn read(&self, kinds: &[String], now: u64) -> Live {
        let all = self.all(now);
        let of = all.values().map(|kept| &kept.item);
        Live {
            now,
            live: of.filter(|i| kinds.contains(&i.kind)).cloned().collect(),
        }
    }

    /// Serves the modules for the life of the door.
    pub(crate) fn serve(&self, folder: &Path) -> io::Result<()> {
        let at = folder.join(SOCKET);
        // of a door that ended; there is one of them for each folder
        match std::fs::symlink_metadata(&at) {
            Ok(was) if was.file_type().is_socket() => std::fs::remove_file(&at)?,
            Ok(_) => return Err(io::Error::other("what is there is no socket")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listen = UnixListener::bind(&at)?;
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
        let (its, readers) = (self.clone(), Arc::new(Semaphore::new(READERS)));
        tokio::spawn(async move {
            loop {
                let Ok(place) = readers.clone().acquire_owned().await else {
                    return;
                };
                let Ok((module, _)) = listen.accept().await else {
                    tokio::time::sleep(HAND).await;
                    continue;
                };
                let its = its.clone();
                tokio::spawn(async move {
                    // one that goes away is not missed
                    let _ = its.tell(module).await;
                    drop(place);
                });
            }
        });
        Ok(())
    }

    async fn tell(&self, module: UnixStream) -> io::Result<()> {
        let me = rustix::process::geteuid().as_raw();
        if module.peer_cred()?.uid() != me {
            return Ok(());
        }
        let (from, mut to) = module.into_split();
        let mut from = BufReader::new(from.take(1024));
        let mut asked = String::new();
        tokio::time::timeout(HAND, from.read_line(&mut asked)).await??;
        let kinds = match serde_json::from_str::<Read>(&asked) {
            Ok(asked) if !asked.read.is_empty() && asked.read.iter().all(|k| reads(k)) => {
                asked.read
            }
            _ => {
                let no = b"{\"error\": \"there is no such kind for a module\"}\n";
                return to.write_all(no).await;
            }
        };
        let mut moved = self.moved.subscribe();
        let mut told = None;
        loop {
            moved.mark_unchanged();
            let all = self.read(&kinds, now());
            let ends = all.live.iter().map(|i| i.until).min();
            if told.as_ref() != Some(&all.live) {
                let line = serde_json::to_string(&all)? + "\n";
                tokio::time::timeout(HAND, to.write_all(line.as_bytes())).await??;
                told = Some(all.live);
            }
            let ends = async {
                match ends {
                    Some(at) => {
                        tokio::time::sleep(Duration::from_millis(at.saturating_sub(now()) + 1))
                            .await;
                    }
                    None => std::future::pending().await,
                }
            };
            let mut more = [0];
            tokio::select! {
                changed = moved.changed() => if changed.is_err() { return Ok(()) },
                () = ends => {}
                // it says nothing else: it went away
                _ = from.read(&mut more) => return Ok(()),
            }
        }
    }
}

/// Whether the modules of the house read this kind.
fn reads(kind: &str) -> bool {
    let its = KINDS.iter().find(|k| k.name == kind);
    its.is_some_and(|k| k.read_by == Who::Microphones)
}

#[cfg(test)]
#[path = "../tests/unit/live.rs"]
mod tests;
