//! The files a Telegram message brings (#1554, #1844).
//!
//! Each is downloaded once, through the relay and straight to the disk, into
//! a private directory where it is named by its SHA-256, and goes to the turn
//! as an attachment of its message when the harness declares that it takes it
//! and is given it as is. A voice message is written down by the command the
//! old engine uses (`[voice]` of its configuration), after the same checks;
//! what it wrote is shown to the person. Any other file, and one the harness is
//! not given as is (a sound a harness does not take, a file larger than it is
//! given), is kept: a copy for this user only in the `incoming/` directory of
//! the conversation's workspace, under a name of its content, which the
//! message's text gives the session with what it is, so that it opens it with
//! its own tools (an audio-transcription skill); the original stays with the
//! message in the core. No byte that came is dropped. This happens beside the
//! ingress loop: the conversation's later messages wait for it and a Stop does
//! not: it ends the downloads and commands at work, and none starts before
//! Resume. The command may be paid by use, so in doubt it is not asked. What
//! cannot be downloaded or kept is told, in Spanish and English, never dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use daimon_core::engine::Incoming;
use daimon_core::files::{MAX_FILE_BYTES, digest_of};
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_core::model::{Attachment, InputKind};
use daimon_engine_flag::JournalEntry;
use daimon_engine_flag::transcriber::Failed;
use daimon_stream::words::{
    KEPT_FOR_IT, KEPT_OF_APP, NOT_GIVEN, OPEN_IT, SAID, kept_as, with_said,
};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{self, Saved};
use crate::{Config, Flag, call, now};

/// The largest picture that goes in a prompt.
const MAX_PICTURE: u64 = 4 * 1024 * 1024;
/// The largest file a harness is given as is: what an adapter reads.
const MAX_GIVEN: u64 = MAX_FILE_BYTES;
/// The longest speech that is written down.
const MAX_SECONDS: u64 = 120;
const RATE: u64 = 16_000;
const PNG: &str = "image/png";
const JPEG: &str = "image/jpeg";
const GIF: &str = "image/gif";
const WEBP: &str = "image/webp";
/// How often the files nobody needs are looked for.
const SWEEP: Duration = Duration::from_secs(3600);
/// How long after the last look that found it needed a file goes: at least a
/// day after the last waiting message that carried it.
const KEPT: Duration = Duration::from_secs(25 * 3600);
const STOPPED: &str = "the person stopped";
const NOT_WRITTEN: &str = "it could not be written down; send it again or write it";
/// What it needs is missing on this host, so it began nothing (#2199).
const CANNOT_BEGIN: &str = "the command that writes voice down cannot begin on this host: a module, a program or its binding is missing there; write it, or send it again once that is repaired";
const NOT_TWICE: &str = "this entry stopped while it was written down, which is not asked twice";
/// Runs a command, and ends its whole group when the standard input closes:
/// this entry holds the other end, so no command outlives it, however it ends.
const TIED: &str = r#"exec 3<&0 </dev/null
"$@" 3<&- &
command=$!
{ read -r _ <&3; kill -9 0; } >/dev/null &
exec 3<&- >/dev/null
wait $command"#;
/// Where the door says which file of a message is a recording, in what it says of
/// the client.
const SPOKEN: &str = "spoken";
/// How much of a transcript the person is shown.
const SHOWN: usize = 1_800;
/// How long a download may be silent: a local Bot API answers `getFile`
/// only once it has the whole file from Telegram, which for a file of a GB
/// takes minutes; the relay waits up to 15 minutes for it (`--getfile-timeout`).
const DOWNLOAD_WAIT: Duration = Duration::from_secs(16 * 60);
/// Where a kept file goes, in the conversation's workspace.
const INCOMING: &str = "incoming";
/// Where in `incoming/` this entry writes a copy before it has a name: its
/// own, so that only what it left there is ever removed.
const STAGING: &str = ".gateway-staging";
/// Telegram's file is not the one an earlier run downloaded (the review of
/// #1850, round 3).
const CHANGED: &str = "what Telegram gives now is not the file that came before; send it again";
/// A kept copy that cannot be made again (the review of #1850, round 2).
const LOST: &str = "its copy in the workspace changed and its original is no longer here nor at Telegram; send it again";

/// Who writes speech down: `transcription_command` and `timeout_seconds` of
/// the old engine's `[voice]`. The command gets the file's path as its last
/// argument and answers `{"text": "..."}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Voice {
    transcription_command: Vec<String>,
    #[serde(default = "timeout")]
    timeout_seconds: u64,
}

fn timeout() -> u64 {
    60
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Picture,
    /// A voice message, the only sound that is written down.
    Voice,
    /// Any other sound: a file like another.
    Audio,
    Other,
}

/// The file of a message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Brought {
    kind: Kind,
    /// How Telegram calls it.
    what: &'static str,
    file_id: String,
    name: String,
    media_type: String,
    bytes: u64,
    seconds: u64,
    /// The digest under which the door of the apps left it beside the journal.
    /// None: it is at Telegram.
    left: Option<String>,
    /// It came with what they wrote, or with files: those go in its message too.
    beside: bool,
}

/// What the person said in an app: the recording that its item names.
pub(crate) fn recorded(file: &Value) -> Option<Brought> {
    let of = |name: &str| file[name].as_str().map(str::to_owned);
    Some(Brought {
        kind: Kind::Voice,
        what: "voice",
        file_id: String::new(),
        name: of("name")?,
        media_type: of("media_type")?,
        bytes: 0,
        seconds: 0,
        left: Some(of("sha256")?),
        beside: false,
    })
}

/// The same, where it is one of the files of a message: the client says which one
/// its microphone made. An earlier release does not look at it, and gives it as a file.
pub(crate) fn recorded_beside(p: &Value) -> Option<Brought> {
    let its = p["client"][SPOKEN].as_str()?;
    let sound = |f: &&Value| {
        f["media_type"]
            .as_str()
            .is_some_and(|t| t.starts_with("audio/"))
    };
    let file = (p["files"].as_array()?.iter()).find(|f| f["sha256"] == its && sound(f))?;
    Some(Brought {
        beside: true,
        ..recorded(file)?
    })
}

/// The file a Telegram message brings, if any.
pub(crate) fn brought(m: &Value) -> Option<Brought> {
    let all = [
        "voice",
        "audio",
        "photo",
        "video",
        "document",
        "sticker",
        "video_note",
    ];
    let what = all.into_iter().find(|k| match &m[*k] {
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    })?;
    let size = |f: &Value| f["file_size"].as_u64().unwrap_or(0);
    let file = match m[what].as_array() {
        // A photo comes in several sizes.
        Some(sizes) => {
            let fit = sizes.iter().filter(|f| size(f) <= MAX_PICTURE);
            fit.max_by_key(|f| size(f)).or(sizes.first())?
        }
        None => &m[what],
    };
    let given = |key: &str, or: &str| file[key].as_str().unwrap_or(or).to_string();
    let (name, media_type) = match what {
        "photo" => ("photo.jpg", "image/jpeg"),
        "voice" => ("voice.ogg", "audio/ogg"),
        "audio" => ("audio", "audio/mpeg"),
        _ => (what, "application/octet-stream"),
    };
    let media_type = given("mime_type", media_type);
    let kind = match what {
        "photo" => Kind::Picture,
        "voice" => Kind::Voice,
        "audio" => Kind::Audio,
        "document" if media_type.starts_with("audio/") => Kind::Audio,
        "document" if media_type.starts_with("image/") => Kind::Picture,
        _ => Kind::Other,
    };
    Some(Brought {
        kind,
        what,
        file_id: given("file_id", ""),
        name: given("file_name", name),
        media_type,
        bytes: size(file),
        seconds: file["duration"].as_u64().unwrap_or(0),
        left: None,
        beside: false,
    })
}

impl Brought {
    /// The digest of a recording that came with more, which is read apart.
    pub(crate) fn beside(&self) -> Option<&str> {
        self.left.as_deref().filter(|_| self.beside)
    }

    /// What the person is told of one that has no words, and why.
    fn unsaid(why: &str, after: [&str; 2]) -> String {
        format!(
            "[No se pudo transcribir la grabación: {}.{}]\n[The recording was not written down: {why}.{}]",
            spanish(why),
            after[0],
            after[1],
        )
    }

    /// The name of its copy in `incoming/`: the beginning of its digest, so
    /// that the same file has the same name after any restart and two files
    /// never one, and its own name with only plain characters, and an ending
    /// of its type when it has none. The `n`th other name, when a copy of that
    /// name was changed in the workspace, is kept beside it.
    fn kept_name(&self, digest: &str, n: usize) -> String {
        let hex = digest.trim_start_matches("sha256:");
        let plain: String = self
            .name
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' => c,
                _ => '_',
            })
            .collect();
        let mut name: String = plain.trim_start_matches('.').chars().take(96).collect();
        if name.is_empty() {
            name = self.what.into();
        }
        let ending = match self.media_type.as_str() {
            "audio/mpeg" => "mp3",
            "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
            "audio/ogg" => "ogg",
            "audio/wav" | "audio/x-wav" => "wav",
            "video/mp4" => "mp4",
            "image/jpeg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "application/pdf" => "pdf",
            _ => "",
        };
        if !name.contains('.') && !ending.is_empty() {
            name = format!("{name}.{ending}");
        }
        let hex = hex.get(..16).unwrap_or(hex);
        if n == 0 {
            format!("{hex}-{name}")
        } else {
            format!("{hex}-{n}-{name}")
        }
    }

    /// How a person who writes Spanish calls it.
    fn spanish(&self) -> &'static str {
        match self.what {
            "voice" => "la nota de voz",
            "audio" => "el audio",
            "photo" => "la foto",
            "video" => "el video",
            "sticker" => "el sticker",
            "video_note" => "el videomensaje",
            _ => "el archivo",
        }
    }
}

/// What became of the file of a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum Got {
    /// It goes with the message.
    File(Attachment),
    /// What was said, with the sound itself where the harness takes it.
    Speech(String, Option<Attachment>),
    /// It was not read, and why.
    Nothing(String),
    /// It is kept where `file.kept_at` says for the session to open with its
    /// own tools, and why it is not given as is; with what was said, of a voice
    /// message written down (#1844).
    Kept {
        file: Attachment,
        said: Option<String>,
        why: String,
    },
    /// What was said in a voice message whose file could not be kept again
    /// for the session, and why (the review of #1850, round 2).
    Unkept { said: String, why: String },
}

/// A size as a person reads it.
fn size(bytes: u64) -> String {
    format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000)
}

/// A bound as the reasons give it.
fn mib(bytes: u64) -> String {
    if bytes.is_multiple_of(1024 * 1024) {
        format!("{} MB", bytes / (1024 * 1024))
    } else {
        size(bytes)
    }
}

/// A reason in Spanish, for the person's notice: each reason this entry
/// gives, with its varying part (a size, an error) as it is.
fn spanish(why: &str) -> String {
    const WHOLE: &[(&str, &str)] = &[
        ("the person stopped", "la persona lo detuvo"),
        (
            NOT_TWICE,
            "esta entrada se detuvo mientras se transcribía, y eso no se pide dos veces",
        ),
        (
            "this entry failed while it read it",
            "esta entrada falló mientras lo leía",
        ),
        (
            "you stopped the conversation before it was",
            "detuviste la conversación antes de que se leyera",
        ),
        (
            "this entry does not know how far it came with it; send it again",
            "esta entrada no sabe hasta dónde llegó con él; envialo de nuevo",
        ),
        (
            "the harness of this conversation is given only pictures and sound",
            "al harness de esta conversación solo se le dan imágenes y sonido",
        ),
        (
            "the harness of this conversation takes no such picture",
            "el harness de esta conversación no acepta esa imagen",
        ),
        (
            "it is not the picture it says",
            "no es la imagen que dice ser",
        ),
        (
            "the harness of this conversation takes no sound",
            "el harness de esta conversación no acepta sonido",
        ),
        (
            "the harness of this conversation does not start",
            "el harness de esta conversación no arranca",
        ),
        (
            "it could not be downloaded; send it again",
            "no se pudo descargar; envialo de nuevo",
        ),
        ("Telegram does not give it", "Telegram no lo entrega"),
        (
            "this entry has nobody to write it down",
            "esta entrada no tiene quién lo transcriba",
        ),
        (
            "it cannot be decoded, or is longer than two minutes",
            "no se puede decodificar, o dura más de dos minutos",
        ),
        ("nothing is heard in it", "no se oye nada"),
        (
            NOT_WRITTEN,
            "no se pudo transcribir; envialo de nuevo o escribilo",
        ),
        (
            CANNOT_BEGIN,
            "el comando que transcribe no puede arrancar en esta máquina: le falta un módulo, un programa o su configuración; escribilo, o envialo de nuevo cuando se arregle",
        ),
        (
            CHANGED,
            "lo que Telegram entrega ahora no es el archivo que llegó antes; envialo de nuevo",
        ),
        (
            LOST,
            "su copia en el workspace cambió y su original ya no está aquí ni en Telegram; envialo de nuevo",
        ),
    ];
    const PREFIX: &[(&str, &str)] = &[
        (
            "it is longer than two minutes, and ",
            "dura más de dos minutos, y ",
        ),
        ("it is over ", "pesa más de "),
        ("it arrived incomplete (", "llegó incompleto ("),
        ("it cannot be read (", "no se puede leer ("),
        ("it could not be kept (", "no se pudo guardar ("),
        (
            "this entry cannot ask for it (",
            "esta entrada no puede pedirlo (",
        ),
        (
            "this entry cannot write (",
            "esta entrada no puede escribir (",
        ),
    ];
    if let Some((_, es)) = WHOLE.iter().find(|(en, _)| *en == why) {
        return (*es).to_string();
    }
    for (en, es) in PREFIX {
        if let Some(rest) = why.strip_prefix(en) {
            let rest = if en.starts_with("it is longer") {
                spanish(rest)
            } else {
                rest.replace(
                    ", more than its harness is shown",
                    ", más de lo que se le muestra a su harness",
                )
                .replace(
                    ", more than a harness is given",
                    ", más de lo que se le da a un harness",
                )
                .replace(" bytes); send it again", " bytes); envialo de nuevo")
                .replace(" of ", " de ")
            };
            return format!("{es}{rest}");
        }
    }
    why.to_string()
}

/// What the person is shown of a transcript.
fn transcript(said: &str) -> String {
    let mut told: String = said.chars().take(SHOWN).collect();
    if told.len() < said.len() {
        told.push_str(" [...]");
    }
    format!("{SAID}{told}")
}

/// What is said after it where the conversation has the sound.
const AS_SOUND: [&str; 2] = [
    " Se la pasé a la conversación como audio.",
    " The conversation has it as a sound.",
];

/// The message as the conversation gets it, when anything is left of it, and
/// what the person is told. What it has already stays with it.
pub(crate) fn finish(
    mut message: Incoming,
    brought: &Brought,
    got: Got,
) -> (Option<Incoming>, Option<String>) {
    let caption = !message.text.trim().is_empty();
    let what = brought.what;
    match got {
        Got::File(file) => {
            message.kind = InputKind::File;
            message.attachments.push(file);
            let told = (brought.beside).then(|| Brought::unsaid(NOT_TWICE, AS_SOUND));
            (Some(message), told)
        }
        Got::Speech(said, file) => {
            let told = transcript(&said);
            message.kind = InputKind::VoiceTranscript;
            message.text = if brought.beside {
                with_said(&message.text, &said)
            } else if caption {
                format!("{}\n{said}", message.text)
            } else {
                said
            };
            message.attachments.extend(file);
            // The app shows the words where the person said them.
            (Some(message), brought.left.is_none().then_some(told))
        }
        Got::Kept { file, said, why } => {
            let at = file.kept_at.clone().unwrap_or_default();
            let begins = if brought.left.is_some() {
                KEPT_OF_APP
            } else {
                KEPT_FOR_IT
            };
            let mut note = format!("{begins}{what}{}", kept_as(&file, &at));
            if brought.seconds > 0 {
                let _ = write!(note, ", {} seconds", brought.seconds);
            }
            let _ = write!(note, ", {}. {NOT_GIVEN}{why}. {OPEN_IT}", file.digest);
            let mut text = Vec::new();
            if caption {
                text.push(message.text.clone());
            }
            text.extend(said.iter().cloned());
            text.push(note);
            message.text = text.join("\n");
            message.kind = if said.is_some() {
                InputKind::VoiceTranscript
            } else {
                InputKind::File
            };
            // Shown by the name it has in the workspace, which needs no words.
            let path = Path::new(&at);
            let shown = match (path.parent(), path.file_name()) {
                (Some(dir), Some(name)) if dir.ends_with(INCOMING) => {
                    format!("{INCOMING}/{}", name.to_string_lossy())
                }
                _ => at.clone(),
            };
            let mut told = said.as_deref().map(transcript).unwrap_or_default();
            if !told.is_empty() {
                told.push('\n');
            }
            let _ = write!(told, "📎 {} · {} → {shown}", file.name, size(file.bytes));
            if brought.left.is_some() {
                // They saw no words of it: why, and that it is not lost.
                told = Brought::unsaid(&why, AS_SOUND);
            }
            message.attachments.push(file);
            (Some(message), Some(told))
        }
        Got::Unkept { said, why } => {
            let told = format!(
                "{}\n[No se pudo guardar {}: {}.]\n[The {what} was not kept: {why}.]",
                transcript(&said),
                brought.spanish(),
                spanish(&why)
            );
            let note = format!("[The Telegram {what} of this message was not kept: {why}.]");
            let mut text = Vec::new();
            if caption {
                text.push(message.text.clone());
            }
            text.extend([said, note]);
            message.text = text.join("\n");
            message.kind = InputKind::VoiceTranscript;
            (Some(message), Some(told))
        }
        // It is among the files of its message, as any other.
        Got::Nothing(why) if brought.beside => {
            (Some(message), Some(Brought::unsaid(&why, ["", ""])))
        }
        Got::Nothing(why) if caption => {
            message.text = format!(
                "[A Telegram {what} came with this message and was not read: {why}.]\n{}",
                message.text
            );
            let told = format!(
                "[No se pudo leer {}: {}. Solo su texto llegó a la conversación.]\n\
                 [The {what} was not read: {why}. Only its caption reached the conversation.]",
                brought.spanish(),
                spanish(&why)
            );
            (Some(message), Some(told))
        }
        Got::Nothing(why) => {
            let told = format!(
                "[No se pudo leer {}: {}.]\n[The {what} was not read: {why}.]",
                brought.spanish(),
                spanish(&why)
            );
            (None, Some(told))
        }
    }
}

/// Set when the person stops: from then on the job of a file starts no command
/// and writes nothing.
#[derive(Clone, Default)]
pub(crate) struct Stopped(Arc<Mutex<bool>>);

impl Stopped {
    fn set(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    fn is(&self) -> bool {
        self.unless(|| ()).is_none()
    }

    /// Does this unless the person stopped; a Stop meanwhile waits for its end.
    fn unless<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let stopped = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (!*stopped).then(f)
    }
}

/// The files being read, by journal item.
pub(crate) struct Media {
    handle: HostHandle,
    config: Config,
    flag: Arc<Flag>,
    jobs: BTreeMap<u64, (JoinHandle<Got>, Stopped)>,
    swept: Option<Instant>,
    /// The receipts of an entry before this one were looked at.
    looked: bool,
    /// The look through `incoming/`, which runs off the loop of items.
    bounding: Option<JoinHandle<()>>,
}

impl Media {
    pub fn new(handle: &HostHandle, config: &Config, flag: &Arc<Flag>) -> Self {
        Self {
            handle: handle.clone(),
            config: config.clone(),
            flag: flag.clone(),
            jobs: BTreeMap::new(),
            swept: None,
            looked: false,
            bounding: None,
        }
    }

    fn receipts(&self) -> PathBuf {
        self.config.dir.join("media")
    }

    fn receipt(&self, seq: u64) -> PathBuf {
        self.receipts().join(format!("{seq}.json"))
    }

    /// Whether the file of an item is being read.
    pub fn reads(&self, seq: u64) -> bool {
        self.jobs.contains_key(&seq)
    }

    /// What became of the file of an item; `None` while it is being read.
    pub fn take(&mut self, seq: u64, brought: &Brought) -> Option<Got> {
        if !self.reads(seq) {
            let reader = Reader {
                handle: self.handle.clone(),
                config: self.config.clone(),
                flag: self.flag.clone(),
                receipt: self.receipt(seq),
                stopped: Stopped::default(),
            };
            let (stopped, brought) = (reader.stopped.clone(), brought.clone());
            let job = std::thread::spawn(move || reader.read(&brought));
            self.jobs.insert(seq, (job, stopped));
        }
        if !self.jobs.get(&seq)?.0.is_finished() {
            return None;
        }
        let failed = |_| Got::Nothing("this entry failed while it read it".into());
        let (job, _) = self.jobs.remove(&seq)?;
        Some(job.join().unwrap_or_else(failed))
    }

    /// A Stop came after it: nobody waits for it any more.
    pub fn stopped(&mut self, seq: u64) -> Got {
        if let Some((_, stopped)) = self.jobs.remove(&seq) {
            stopped.set();
        }
        Got::Nothing("you stopped the conversation before it was".into())
    }

    /// The item is settled in the journal too: its receipt is not needed.
    pub fn settled(&self, seq: u64) {
        let _ = std::fs::remove_file(self.receipt(seq));
    }

    /// Removes, once, the receipts of items settled in the journal by an entry
    /// that ended before it removed them ([`Self::settled`]): kept for a day,
    /// they would hold a downgrade back for nothing. `items` are all that are
    /// not settled.
    /// Nothing else writes here meanwhile: only the ingress loop, which calls
    /// this, starts the readers that write receipts ([`Self::take`]).
    pub fn left_behind(&mut self, items: &[JournalEntry]) {
        if !std::mem::replace(&mut self.looked, true) {
            left_behind(&self.receipts(), |seq| items.iter().any(|e| e.seq == seq));
        }
    }

    /// Removes, now and then, what nobody needs any more. `items` are all that
    /// are not settled. The copies in `incoming/` are bounded by a thread of
    /// their own: reading them never holds up a Stop.
    pub fn sweep(&mut self, items: &[JournalEntry]) {
        if self.swept.is_some_and(|at| at.elapsed() < SWEEP) {
            return;
        }
        let waits = |name: &str| items.iter().any(|e| e.seq.to_string() == name);
        if call(&self.handle, |_, _| ()).is_none() {
            return;
        }
        self.swept = Some(Instant::now());
        sweep(&self.receipts(), waits);
        let Some(needed) = needed_now(&self.handle, &self.receipts()) else {
            return;
        };
        sweep(&self.config.attachments(), |name| {
            needed.contains(&format!("sha256:{name}"))
        });
        if self.bounding.as_ref().is_some_and(|b| !b.is_finished()) {
            return;
        }
        let conversation = ConversationId::new(&self.config.conversation.id);
        let workspace = call(&self.handle, move |core, _| core.workspace(&conversation));
        let own = self.config.dir.join("workspace");
        let mut dirs = vec![own.join(INCOMING)];
        if let Some(dir) = workspace.flatten().map(PathBuf::from) {
            dirs.insert(0, dir.join(INCOMING));
        }
        dirs.dedup();
        let (handle, receipts) = (self.handle.clone(), self.receipts());
        let most = self.config.incoming_max_bytes;
        self.bounding = Some(std::thread::spawn(move || {
            // Asked again right before a copy goes: a message may need it now.
            let still = |hex: &str| needed_now(&handle, &receipts).is_none_or(|n| pending(&n, hex));
            sweep_incoming(&dirs, most, &needed, &still);
        }));
    }
}

/// The digests of the files that messages not settled still need: those the
/// core's originals carry, and those of the receipts of messages it does not
/// have yet. `None` while the core cannot say.
fn needed_now(handle: &HostHandle, receipts: &Path) -> Option<BTreeSet<String>> {
    needed_in(receipts, || call(handle, |core, _| core.attached()))
}

/// As [`needed_now`], with `attached` asking the core.
fn needed_in(
    receipts: &Path,
    attached: impl FnOnce() -> Option<BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    // The receipts first: a file goes from its receipt to its original in the
    // core, and the receipt is removed only after; read the other way round,
    // one moving meanwhile would be in neither. One that cannot be read
    // answers nothing.
    let mut needed = BTreeSet::new();
    match std::fs::read_dir(receipts) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return None,
        Ok(found) => {
            for receipt in found {
                let file = step(&receipt.ok()?.path()).ok()?.and_then(Step::file);
                needed.extend(file.map(|f| f.digest));
            }
        }
    }
    needed.extend(attached()?);
    Some(needed)
}

/// Held while a copy in `incoming/` is chosen for a message until its receipt
/// says so, and while one is let go after its last check: a copy is never
/// removed as it is taken (the review of #1850, round 3).
static ADOPTING: Mutex<()> = Mutex::new(());

fn adopting() -> std::sync::MutexGuard<'static, ()> {
    ADOPTING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a copy named by these first characters of a digest is needed.
fn pending(needed: &BTreeSet<String>, hex: &str) -> bool {
    needed
        .iter()
        .any(|d| d.trim_start_matches("sha256:").starts_with(hex))
}

/// What a file is: the same file, unchanged, when all of it is the same.
fn identity(meta: &std::fs::Metadata) -> (u64, u64, u64, Option<SystemTime>) {
    use std::os::unix::fs::MetadataExt as _;
    (meta.dev(), meta.ino(), meta.len(), meta.modified().ok())
}

/// Bounds what this entry left in the `incoming/` directories: an interrupted
/// copy (only in this entry's own staging directory there) goes a day after it
/// stopped; past `most` bytes in all, the oldest copies go, never one younger
/// than a day, one a message not settled needs (`needed`, and `still` asked
/// again right before it goes), one changed since it was looked at, nor one
/// whose content is not the one its name gives (a person changed it, or it is
/// theirs). Only a copy that may go is read.
fn sweep_incoming(
    dirs: &[PathBuf],
    most: u64,
    needed: &BTreeSet<String>,
    still: &dyn Fn(&str) -> bool,
) {
    let now = SystemTime::now();
    let old = |t: SystemTime| now.duration_since(t).is_ok_and(|age| age > KEPT);
    let mut copies = Vec::new();
    for dir in dirs {
        for entry in std::fs::read_dir(dir.join(STAGING))
            .into_iter()
            .flatten()
            .flatten()
        {
            let meta = entry.metadata();
            let changed = meta
                .as_ref()
                .ok()
                .filter(|m| m.is_file())
                .and_then(|m| m.modified().ok());
            if changed.is_some_and(old) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let Ok(changed) = meta.modified() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let hex = name
                .get(..16)
                .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(hex) = hex.filter(|_| name.as_bytes().get(16) == Some(&b'-')) {
                copies.push((changed, meta.len(), path, hex.to_string(), identity(&meta)));
            }
        }
    }
    let mut total: u64 = copies.iter().map(|c| c.1).sum();
    copies.sort();
    for (changed, bytes, path, hex, was) in copies {
        if total <= most {
            break;
        }
        if !old(changed) || pending(needed, &hex) {
            continue;
        }
        let read = std::fs::File::open(&path).and_then(|f| {
            let same = identity(&f.metadata()?) == was;
            Ok(same
                && digest_of(f)?
                    .0
                    .trim_start_matches("sha256:")
                    .starts_with(&hex))
        });
        if !read.unwrap_or(false) {
            continue;
        }
        // The last check and the removal, with no copy taken meanwhile.
        let _held = adopting();
        if still(&hex) {
            continue;
        }
        let now = std::fs::symlink_metadata(&path);
        if now.is_ok_and(|m| identity(&m) == was) && std::fs::remove_file(&path).is_ok() {
            total -= bytes;
        }
    }
}

/// Removes the receipts of the items that do not wait any more.
fn left_behind(receipts: &Path, waits: impl Fn(u64) -> bool) {
    for entry in std::fs::read_dir(receipts).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let seq = name.to_str().and_then(|n| n.strip_suffix(".json"));
        if seq.and_then(|s| s.parse().ok()).is_some_and(|s| !waits(s)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Removes the files of a directory that were not needed for long. The time of
/// one that is needed, by its name without ending, is the time of this look.
fn sweep(dir: &Path, needed: impl Fn(&str) -> bool) {
    let now = SystemTime::now();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // Adapters give a picture a second name there, with its ending.
        let path = entry.path();
        if needed(&path.file_stem().unwrap_or_default().to_string_lossy()) {
            let _ = std::fs::File::open(&path).and_then(|f| f.set_modified(now));
            continue;
        }
        let last = entry.metadata().and_then(|m| m.modified());
        if last.is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > KEPT)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where an item is, written down so that a restart neither downloads a file
/// nor has speech written down a second time.
#[derive(Serialize, Deserialize)]
enum Step {
    /// The file is here.
    Kept(Attachment),
    /// The command was started (an entry before #1844).
    Asked,
    /// The command was started on this file, which is kept all the same.
    AskedWith(Attachment),
    Done(Got),
}

impl Step {
    /// The file it names, which its message still needs.
    fn file(self) -> Option<Attachment> {
        match self {
            Self::Kept(file)
            | Self::AskedWith(file)
            | Self::Done(Got::File(file) | Got::Kept { file, .. }) => Some(file),
            Self::Done(Got::Speech(_, file)) => file,
            Self::Asked | Self::Done(Got::Nothing(_) | Got::Unkept { .. }) => None,
        }
    }
}

/// The secret this entry and its relay share: one line in a file that only
/// their user can read.
pub(crate) fn secret(path: &Path) -> Result<String, String> {
    owner_secret(path, "the relay's secret")
}

/// A secret of this entry's user (`what` names it): one line of 32
/// characters or more in a file that only that user can read.
pub(crate) fn owner_secret(path: &Path, what: &str) -> Result<String, String> {
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode());
    if mode.is_ok_and(|m| m & 0o077 != 0) {
        return Err(format!("others can read {what}"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{what}: {e}"))?;
    let secret = text.trim();
    let plain = secret.len() >= 32 && secret.chars().all(|c| c.is_ascii_graphic());
    let plain = plain.then(|| secret.to_string());
    plain.ok_or(format!("{what} is not one line of 32 characters or more"))
}

/// Whether an entry before #1844 reads this receipt as this one does: only
/// one that is done with a file given as is, with speech, or with nothing.
/// Not a file downloaded and not yet decided (that entry gives up a document
/// it has the bytes of, and downloads sound again under its old limit), one
/// being written down, nor one kept for the session. An error where the
/// receipt cannot be read: that is not known, and no answer of either.
pub(crate) fn earlier_reads(receipt: &Path) -> Result<bool, String> {
    Ok(
        match step(receipt).map_err(|e| format!("{}: {e}", receipt.display()))? {
            Some(Step::Done(Got::File(file))) => file.kept_at.is_none(),
            Some(Step::Done(Got::Speech(_, file))) => file.is_none_or(|f| f.kept_at.is_none()),
            None | Some(Step::Asked | Step::Done(Got::Nothing(_))) => true,
            Some(
                Step::Kept(_)
                | Step::AskedWith(_)
                | Step::Done(Got::Kept { .. } | Got::Unkept { .. }),
            ) => false,
        },
    )
}

/// Whether an entry before #1844 finds this item finished in its receipt:
/// done with a file given as is, with speech, or with nothing.
pub(crate) fn earlier_finished(receipt: &Path) -> Result<bool, String> {
    let done = matches!(step(receipt), Ok(Some(Step::Done(_))));
    Ok(earlier_reads(receipt)? && done)
}

/// The step an item reached; an error when there is one that cannot be read.
fn step(receipt: &Path) -> std::io::Result<Option<Step>> {
    match std::fs::read(receipt) {
        Ok(body) => Ok(Some(serde_json::from_slice(&body)?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Why a file is not given as is, and what was said in it, if anything.
type NotGiven = (Option<String>, String);

/// The job of one file.
struct Reader {
    handle: HostHandle,
    config: Config,
    flag: Arc<Flag>,
    receipt: PathBuf,
    stopped: Stopped,
}

impl Reader {
    fn read(&self, b: &Brought) -> Got {
        let _reading = crate::crossing::Reading::begin();
        let before = match step(&self.receipt) {
            Ok(None) => None,
            Ok(Some(Step::Kept(file))) => Some(file),
            Ok(Some(Step::Done(got))) => return self.recovered(b, got),
            Ok(Some(Step::Asked)) => return Got::Nothing(NOT_TWICE.into()),
            Ok(Some(Step::AskedWith(file))) => {
                // Not asked again, and its bytes are the session's all the same.
                let got = match self.here(&file) {
                    // A harness that takes sound gets it as it is.
                    Some(_) if self.sound(&file).is_ok() => Ok(Got::File(file)),
                    Some(path) => self.for_session(b, file, &path, None, NOT_TWICE),
                    None => Err(NOT_TWICE.into()),
                };
                return self.done(got.unwrap_or_else(Got::Nothing));
            }
            Err(e) => {
                eprintln!("daimon-entry: {}: {e}", self.receipt.display());
                return Got::Nothing(
                    "this entry does not know how far it came with it; send it again".into(),
                );
            }
        };
        let got = self.fetched(b, before).and_then(|(file, path)| {
            self.given(b, &file, &path)
                .or_else(|(said, why)| self.for_session(b, file, &path, said, &why))
        });
        self.done(got.unwrap_or_else(Got::Nothing))
    }

    /// What became of it, as an earlier run wrote it down: a kept copy that is
    /// gone or was changed in the workspace is made again, under a name no
    /// other file has, from the kept original; when that is gone too, from
    /// Telegram's file only when it is the same content. A path whose content
    /// is not the file is never given, and what was said is never asked again.
    fn recovered(&self, b: &Brought, got: Got) -> Got {
        let Got::Kept { file, said, why } = &got else {
            return got;
        };
        let at = file.kept_at.as_deref().map(Path::new);
        if at.is_some_and(|at| same(at, &file.digest)) {
            return got;
        }
        let file = Attachment {
            kept_at: None,
            ..file.clone()
        };
        let path = match self.here(&file) {
            Some(path) => Ok(path),
            None => match b
                .left
                .as_ref()
                .map_or_else(|| self.download(b), |digest| self.left(b, digest))
            {
                Ok((again, path)) if again.digest == file.digest => Ok(path),
                Ok(_) | Err(_) if self.stopped.is() => Err(STOPPED.to_string()),
                Ok(_) | Err(_) => Err(LOST.to_string()),
            },
        };
        let again = path.and_then(|path| self.for_session(b, file, &path, said.clone(), why));
        self.done(match (again, said) {
            (Ok(again), _) => again,
            (Err(why), Some(said)) => Got::Unkept {
                said: said.clone(),
                why,
            },
            (Err(why), None) => Got::Nothing(why),
        })
    }

    /// Writes down what became of it, and gives it.
    fn done(&self, got: Got) -> Got {
        if let Err(e) = self.reached(&Step::Done(got.clone())) {
            eprintln!("daimon-entry: {}: {e}", self.receipt.display());
        }
        got
    }

    /// Writes down how far it came, unless the person stopped.
    fn reached(&self, step: &Step) -> Result<(), String> {
        let body = json!(step).to_string();
        self.stopped
            .unless(|| write(&self.receipt, body.as_bytes()))
            .ok_or(STOPPED)?
            .map_err(|e| format!("this entry cannot write ({e})"))
    }

    /// The file, downloaded once: the one an earlier run kept when it is still
    /// whole.
    fn fetched(
        &self,
        b: &Brought,
        before: Option<Attachment>,
    ) -> Result<(Attachment, PathBuf), String> {
        if let Some(file) = &before
            && let Some(path) = self.here(file)
        {
            return Ok((file.clone(), path));
        }
        let (file, path) = match &b.left {
            Some(digest) => self.left(b, digest)?,
            None => self.download(b)?,
        };
        // What an earlier run kept is the file: other bytes are not it (the
        // review of #1850, round 3).
        if before.is_some_and(|before| before.digest != file.digest) {
            return Err(CHANGED.into());
        }
        self.reached(&Step::Kept(file.clone()))?;
        Ok((file, path))
    }

    /// The file that came with the item, kept here as one that is downloaded.
    fn left(&self, b: &Brought, digest: &str) -> Result<(Attachment, PathBuf), String> {
        let unkept = |e: &dyn std::fmt::Display| format!("it could not be kept ({e})");
        let store = &self.config.flag_store;
        let most = self.config.max_file_bytes;
        let body = daimon_engine_flag::read_gateway_file(store, digest, most);
        let body = body.map_err(|e| unkept(&e))?;
        let stem = self.receipt.file_stem().unwrap_or_default();
        let part = (self.config.attachments()).join(format!("{}.part", stem.to_string_lossy()));
        write(&part, &body).map_err(|e| unkept(&e))?;
        self.named(b, &part)
    }

    /// Where a kept file is, when it is still the one that was kept.
    fn here(&self, file: &Attachment) -> Option<PathBuf> {
        let path = self.path(&file.digest);
        let read = std::fs::File::open(&path).and_then(digest_of);
        read.is_ok_and(|(d, _)| d == file.digest).then_some(path)
    }

    /// The file as the harness gets it with its message; or why it is not given
    /// as is, with what was said in it.
    fn given(&self, b: &Brought, file: &Attachment, path: &Path) -> Result<Got, NotGiven> {
        let alone = |why: String| (None, why);
        match b.kind {
            Kind::Picture => self.picture(b, file, path).map_err(alone),
            Kind::Voice => self.voice(b, file, path),
            Kind::Audio => self.sound(file).map_err(alone),
            Kind::Other => Err(alone(
                "the harness of this conversation is given only pictures and sound".into(),
            )),
        }
    }

    fn picture(&self, b: &Brought, file: &Attachment, path: &Path) -> Result<Got, String> {
        // One that takes any picture opens what it is not shown as a file.
        let any = self.taken("image/*")?;
        if !any && !self.taken(&b.media_type)? {
            return Err("the harness of this conversation takes no such picture".into());
        }
        let most = if any { MAX_GIVEN } else { MAX_PICTURE };
        if file.bytes > most {
            return Err(format!(
                "it is over {}, more than its harness is shown",
                mib(most)
            ));
        }
        let mut head = Vec::new();
        let opened = std::fs::File::open(path).and_then(|f| f.take(16).read_to_end(&mut head));
        opened.map_err(|e| format!("it cannot be read ({e})"))?;
        let media_type = match picture_type(&head) {
            Some(is) if any || self.taken(is)? => is,
            None if any && [PNG, JPEG, GIF, WEBP].contains(&b.media_type.as_str()) => {
                "application/octet-stream"
            }
            None if any => &b.media_type,
            _ => return Err("it is not the picture it says".into()),
        };
        let media_type = media_type.into();
        Ok(Got::File(Attachment {
            media_type,
            ..file.clone()
        }))
    }

    fn sound(&self, file: &Attachment) -> Result<Got, String> {
        if !self.taken(&file.media_type)? {
            return Err("the harness of this conversation takes no sound".into());
        }
        if file.bytes > MAX_GIVEN {
            return Err(format!(
                "it is over {}, more than a harness is given",
                mib(MAX_GIVEN)
            ));
        }
        Ok(Got::File(file.clone()))
    }

    fn voice(&self, b: &Brought, file: &Attachment, path: &Path) -> Result<Got, NotGiven> {
        let given = self.sound(file).map_err(|why| (None, why));
        if b.seconds > MAX_SECONDS {
            let long =
                |(_, why): NotGiven| (None, format!("it is longer than two minutes, and {why}"));
            return given.map_err(long);
        }
        match (self.transcribe(file, path), given) {
            // The words are what the person gave to the app.
            (Ok(said), _) if b.left.is_some() => Ok(Got::Speech(said, None)),
            (Ok(said), Ok(_)) => Ok(Got::Speech(said, Some(file.clone()))),
            (Ok(said), Err((_, why))) => Err((Some(said), why)),
            (Err(why), _) => Err((None, why)),
        }
    }

    /// Keeps the file in the workspace's `incoming/` for the session to open
    /// with its own tools: a copy of its own, for this user only, named by its
    /// content; where that cannot be done, in the `incoming/` of the entry's
    /// own workspace, and only when neither can, the session is given where
    /// this entry keeps it (until a day after its message settles). A Stop
    /// does not wait for the copy: it ends it.
    fn for_session(
        &self,
        b: &Brought,
        file: Attachment,
        path: &Path,
        said: Option<String>,
        why: &str,
    ) -> Result<Got, String> {
        let conversation = ConversationId::new(&self.config.conversation.id);
        let workspace = call(&self.handle, move |core, _| core.workspace(&conversation));
        let workspace = workspace.flatten().map(PathBuf::from);
        let own = self.config.dir.join("workspace");
        let mut at = path.to_path_buf();
        // Until the receipt names the copy, it is not let go.
        let _held = adopting();
        for dir in [workspace.unwrap_or_else(|| own.clone()), own] {
            let incoming = dir.join(INCOMING);
            match place(path, &incoming, b, &file.digest, &self.stopped) {
                Ok(to) => {
                    at = to;
                    break;
                }
                Err(_) if self.stopped.is() => return Err(STOPPED.into()),
                Err(e) => eprintln!("daimon-entry: {}: {e}", incoming.display()),
            }
        }
        let kept_at = Some(at.display().to_string());
        let got = Got::Kept {
            file: Attachment { kept_at, ..file },
            said,
            why: why.into(),
        };
        if let Err(e) = self.reached(&Step::Done(got.clone())) {
            if self.stopped.is() {
                return Err(STOPPED.into());
            }
            eprintln!("daimon-entry: {}: {e}", self.receipt.display());
        }
        Ok(got)
    }

    /// Whether the harness takes files of this type, once it has said so.
    fn taken(&self, media_type: &str) -> Result<bool, String> {
        for _ in 0..240 {
            if self.stopped.is() {
                break;
            }
            let conversation = ConversationId::new(&self.config.conversation.id);
            let media_type = media_type.to_string();
            let taken = call(&self.handle, move |core, _| {
                core.takes(&conversation, &media_type)
            });
            if let Some(Some(taken)) = taken {
                return Ok(taken);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err("the harness of this conversation does not start".into())
    }

    /// Telegram's file, written to the disk as it comes and kept under its
    /// digest. Reading it again changes nothing, so a failure that may pass is
    /// tried again.
    fn download(&self, b: &Brought) -> Result<(Attachment, PathBuf), String> {
        let most = self.config.max_file_bytes;
        let large = || format!("it is over {}", mib(most));
        if b.bytes > most {
            return Err(large());
        }
        let relay = self.config.telegram.as_deref();
        let relay = relay.ok_or("this being has no Telegram")?;
        let url = format!("{relay}/downloadFile");
        let ask = json!({ "file_id": b.file_id }).to_string();
        // The relay gives files only to who has the same secret.
        let secret = self.config.relay_secret.as_deref().map(secret).transpose();
        let secret = secret.map_err(|e| format!("this entry cannot ask for it ({e})"))?;
        let headers = [
            ("Content-Type", "application/json"),
            ("X-Relay-Secret", secret.as_deref().unwrap_or_default()),
        ];
        let unkept = |e: std::io::Error| format!("it could not be kept ({e})");
        let dir = self.config.attachments();
        let mut new = std::fs::DirBuilder::new();
        new.recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(unkept)?;
        let stem = self
            .receipt
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let part = dir.join(format!("{stem}.part"));
        let goes_on = || !self.stopped.is();
        let mut failed = "it could not be downloaded; send it again".to_string();
        for wait in [1, 4, 0] {
            if self.stopped.is() {
                break;
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true).mode(0o600);
            let mut out = options.open(&part).map_err(unkept)?;
            let wait_for = DOWNLOAD_WAIT;
            let saved = http::post_into(
                &url,
                &headers,
                ask.as_bytes(),
                wait_for,
                most,
                &mut out,
                &goes_on,
            );
            // Telegram said how large it is: what came is whole only when it
            // is all of it (a local Bot API may still be writing it).
            let got = out.metadata().map_or(0, |m| m.len());
            if matches!(saved, Saved::Whole) && b.bytes > 0 && got != b.bytes {
                failed = format!(
                    "it arrived incomplete ({got} of {} bytes); send it again",
                    b.bytes
                );
                let _ = std::fs::remove_file(&part);
                std::thread::sleep(Duration::from_secs(wait));
                continue;
            }
            let kept = match saved {
                Saved::Whole => out
                    .sync_all()
                    .map_err(unkept)
                    .and_then(|()| self.named(b, &part)),
                Saved::TooLarge => Err(large()),
                Saved::Stopped => Err(STOPPED.into()),
                Saved::Status(status) if status < 500 && status != 429 => {
                    Err("Telegram does not give it".into())
                }
                Saved::Unwritten(e) => Err(unkept(e)),
                Saved::Status(_) | Saved::Refused | Saved::Unacknowledged => {
                    let _ = std::fs::remove_file(&part);
                    std::thread::sleep(Duration::from_secs(wait));
                    continue;
                }
            };
            let _ = std::fs::remove_file(&part);
            return kept;
        }
        let _ = std::fs::remove_file(&part);
        Err(failed)
    }

    /// The whole download, named by its digest, for this user only.
    fn named(&self, b: &Brought, part: &Path) -> Result<(Attachment, PathBuf), String> {
        let unkept = |e: std::io::Error| format!("it could not be kept ({e})");
        let (digest, bytes) = std::fs::File::open(part)
            .and_then(digest_of)
            .map_err(unkept)?;
        let path = self.path(&digest);
        self.stopped
            .unless(|| {
                std::fs::rename(part, &path)?;
                // So that the name outlives a power cut too.
                path.parent()
                    .map_or(Ok(()), |dir| std::fs::File::open(dir)?.sync_all())
            })
            .ok_or(STOPPED)?
            .map_err(unkept)?;
        let file = Attachment {
            name: b.name.clone(),
            media_type: b.media_type.clone(),
            bytes,
            digest,
            kept_at: None,
        };
        Ok((file, path))
    }

    fn path(&self, digest: &str) -> PathBuf {
        let hex = digest.trim_start_matches("sha256:");
        self.config.attachments().join(hex)
    }

    /// Speech as text, as the old engine takes it: the whole clip is decoded
    /// first and silence is not sent; the command runs once, and what it did
    /// not finish is not asked again. Only one that could not begin, and called
    /// no provider for sure, is tried again a few times.
    fn transcribe(&self, file: &Attachment, path: &Path) -> Result<String, String> {
        let voice = self.config.voice.as_ref();
        let voice = voice.ok_or("this entry has nobody to write it down")?;
        let (program, args) = voice
            .transcription_command
            .split_first()
            .ok_or("this entry has nobody to write it down")?;
        let mut decode = tied("ffmpeg");
        decode.args(["-v", "error", "-nostdin", "-i"]).arg(path);
        decode.args(["-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "pipe:1"]);
        let wait = Duration::from_secs(15);
        let sound = run(decode, MAX_SECONDS * RATE * 4, wait, &self.stopped)
            .ok_or("it cannot be decoded, or is longer than two minutes")?;
        let loud = |v: &[u8]| {
            let v = <[u8; 4]>::try_from(v).map_or(0.0, f32::from_le_bytes);
            v.is_finite() && v.abs() >= 0.0001
        };
        if !sound.chunks_exact(4).any(loud) {
            return Err("nothing is heard in it".into());
        }
        self.reached(&Step::AskedWith(file.clone()))?;
        let wait = Duration::from_secs(voice.timeout_seconds);
        for tries in 1.. {
            // Asked before, and then it is not run: that it is missing after it
            // ran does not say that it called nobody.
            let failed = if there(program) {
                let mut command = tied(program);
                command.args(args).arg(path);
                let Some((out, status)) = ran(command, 64 * 1024, wait, &self.stopped) else {
                    break;
                };
                if status.success() {
                    let said = said(&out).ok_or(NOT_WRITTEN)?;
                    self.transcriber_works(true);
                    return Ok(said);
                }
                Failed::of(&out, status.code())
            } else {
                Failed::NO_PROGRAM
            };
            let again = failed.again_after(tries);
            eprintln!(
                "daimon-entry: a voice message was not written down: {}, a provider called: {}, try {tries}, {}",
                if failed.not_started {
                    "the command could not begin"
                } else {
                    "the command failed"
                },
                failed
                    .provider_called
                    .map_or("not known", |called| if called { "maybe" } else { "no" }),
                again.map_or("not tried again".into(), |wait| format!(
                    "again in {} s",
                    wait.as_secs()
                )),
            );
            if !failed.not_started {
                break;
            }
            self.transcriber_works(false);
            let until = Instant::now() + again.ok_or(CANNOT_BEGIN)?;
            while Instant::now() < until {
                if self.stopped.is() {
                    return Err(STOPPED.into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Err(NOT_WRITTEN.into())
    }

    /// Said where the Gateway reads it, which raises one alert for this host.
    fn transcriber_works(&self, works: bool) {
        if let Some(Err(e)) = self.flag.with(|s| s.transcriber_works(works, now())) {
            eprintln!("daimon-entry: whether voice can be written down is not noted: {e}");
        }
    }
}

/// Whether a program is there to be started, by its path or its name.
fn there(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if program.contains('/') {
        Path::new(program).exists()
    } else {
        std::env::split_paths(&path).any(|dir| dir.join(program).exists())
    }
}

/// Whether the file at `path` is the content of this digest.
fn same(path: &Path, digest: &str) -> bool {
    let read = std::fs::File::open(path).and_then(digest_of);
    read.is_ok_and(|(d, _)| d == digest)
}

/// Where the copy of a file is in `incoming`: one of its names that already
/// has this content, or a new copy under the first name that is free. A copy
/// changed in the workspace stays as it is.
fn place(
    from: &Path,
    incoming: &Path,
    b: &Brought,
    digest: &str,
    stopped: &Stopped,
) -> std::io::Result<PathBuf> {
    for n in 0..64 {
        let to = incoming.join(b.kept_name(digest, n));
        match std::fs::symlink_metadata(&to) {
            Err(e) if e.kind() == ErrorKind::NotFound => match copy(from, &to, stopped) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                copied => return copied.map(|()| to),
            },
            Ok(m) if m.is_file() && same(&to, digest) => return Ok(to),
            _ => {}
        }
    }
    Err(std::io::Error::other("no free name"))
}

/// A private copy of a file, whole or none, for this user only, under a name
/// no file has. It is written in a file of its own, made new for this copy in
/// this entry's staging directory, and only that file is removed after: one an
/// earlier copy left, which may be the very file a name now has, is never
/// written again. A Stop ends it between pieces, and no copy is named after it.
fn copy(from: &Path, to: &Path, stopped: &Stopped) -> std::io::Result<()> {
    let dir = to.parent().unwrap_or(Path::new("."));
    let staging = dir.join(STAGING);
    let mut new = std::fs::DirBuilder::new();
    new.recursive(true).mode(0o700).create(&staging)?;
    let (part, mut out) = fresh(&staging)?;
    let copied = (|| {
        let mut source = std::fs::File::open(from)?;
        let mut piece = vec![0; 256 * 1024];
        loop {
            if stopped.is() {
                return Err(std::io::Error::other(STOPPED));
            }
            match source.read(&mut piece)? {
                0 => break,
                n => out.write_all(&piece[..n])?,
            }
        }
        out.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        out.sync_all()?;
        // A link, never a rename: a file of that name, which a person may have
        // changed, is never replaced.
        stopped
            .unless(|| std::fs::hard_link(&part, to))
            .unwrap_or_else(|| Err(std::io::Error::other(STOPPED)))
    })();
    drop(out);
    let _ = std::fs::remove_file(&part);
    copied?;
    std::fs::File::open(dir)?.sync_all()
}

/// A file made new in `dir`, under a name no file had.
fn fresh(dir: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    loop {
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let part = dir.join(format!("{}-{nanos}-{n}.part", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        match options.open(&part) {
            Ok(out) => return Ok((part, out)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && n < u64::from(u32::MAX) => {}
            Err(e) => return Err(e),
        }
    }
}

/// The type of a picture a model is shown, by its content.
fn picture_type(body: &[u8]) -> Option<&'static str> {
    let webp = body.starts_with(b"RIFF") && body.get(8..12) == Some(b"WEBP");
    match body {
        _ if body.starts_with(b"\x89PNG\r\n\x1a\n") => Some(PNG),
        _ if body.starts_with(b"\xff\xd8\xff") => Some(JPEG),
        _ if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") => Some(GIF),
        _ if webp => Some(WEBP),
        _ => None,
    }
}

/// The text of a finished transcript.
fn said(out: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(out).ok()?;
    let text = v["text"].as_str()?.trim();
    let whole = v["final"] != false && v["partial"] != true;
    (whole && (1..=16_000).contains(&text.len())).then(|| text.to_string())
}

/// Writes a private file whole.
pub(crate) fn write(path: &Path, body: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        let mut new = std::fs::DirBuilder::new();
        new.recursive(true).mode(0o700).create(dir)?;
    }
    let part = path.with_extension("part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let mut file = options.open(&part)?;
    file.write_all(body)?;
    file.sync_all()?;
    std::fs::rename(part, path)?;
    // So that the name outlives a power cut too.
    path.parent()
        .map_or(Ok(()), |dir| std::fs::File::open(dir)?.sync_all())
}

/// A command that ends with this process ([`run`] gives it its input).
pub(crate) fn tied(program: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", TIED, "sh", program]);
    command
}

/// What a command writes, when it ends well: see [`ran`].
fn run(command: Command, most: u64, wait: Duration, stopped: &Stopped) -> Option<Vec<u8>> {
    let (out, status) = ran(command, most, wait, stopped)?;
    status.success().then_some(out)
}

/// What a command writes, when it ends in time with no more than `most`
/// bytes, and the person does not stop; and how it ended. Nothing it
/// started outlives it.
pub(crate) fn ran(
    mut command: Command,
    most: u64,
    wait: Duration,
    stopped: &Stopped,
) -> Option<(Vec<u8>, ExitStatus)> {
    let end = Instant::now() + wait;
    command.process_group(0);
    command.stdin(Stdio::piped()).stderr(Stdio::null());
    command.stdout(Stdio::piped());
    let mut child = stopped.unless(|| command.spawn())?.ok()?;
    let _input = child.stdin.take(); // open until here it is over
    let mut stdout = child.stdout.take()?.take(most + 1);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let read = stdout.read_to_end(&mut out);
        let _ = tx.send(read.ok().map(|_| out));
    });
    let tick = Duration::from_millis(10);
    let goes_on = || Instant::now() < end && !stopped.is();
    let out = loop {
        match rx.recv_timeout(tick) {
            Err(RecvTimeoutError::Timeout) if goes_on() => {}
            read => break read.ok().flatten(),
        }
    };
    let out = out.filter(|o| o.len() as u64 <= most);
    let mut ended = None;
    while out.is_some() && goes_on() {
        if let Ok(Some(status)) = child.try_wait() {
            ended = Some(status);
            break;
        }
        std::thread::sleep(tick);
    }
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    let _ = child.wait();
    out.zip(ended)
}

#[cfg(test)]
mod tests {
    use daimon_stream::words::without_note;

    use super::*;

    #[test]
    fn the_file_of_a_message_is_what_telegram_calls_it() {
        let kind = |m: Value| brought(&m).map(|b| (b.what, b.kind));
        assert_eq!(kind(json!({"text": "x", "photo": [], "voice": {}})), None);
        let doc = |mime: &str| json!({"document": {"file_id": "d", "mime_type": mime}});
        assert_eq!(kind(doc("image/png")), Some(("document", Kind::Picture)));
        assert_eq!(kind(doc("image/webp")), Some(("document", Kind::Picture)));
        assert_eq!(
            kind(doc("application/pdf")),
            Some(("document", Kind::Other))
        );
        assert_eq!(kind(doc("audio/mp4")), Some(("document", Kind::Audio)));
        let audio = json!({"audio": {"file_id": "a", "duration": 3}});
        assert_eq!(kind(audio), Some(("audio", Kind::Audio)));
        let voice = json!({"voice": {"file_id": "v", "duration": 3}});
        assert_eq!(kind(voice), Some(("voice", Kind::Voice)));
        let video = json!({"video": {"file_id": "v"}});
        assert_eq!(kind(video), Some(("video", Kind::Other)));
    }

    #[test]
    fn a_kept_file_has_a_stable_plain_name_and_a_notice_without_words() {
        let m = json!({"audio": {"file_id": "a", "file_name": "Reunión 1/2", "mime_type": "audio/mp4",
                                  "file_size": 92_000_000, "duration": 3600}});
        let b = brought(&m).unwrap_or_else(|| panic!("no file"));
        let digest = format!("sha256:{}", "ab".repeat(32));
        assert_eq!(b.kept_name(&digest, 0), "abababababababab-Reuni_n_1_2.m4a");
        let dot = brought(&json!({"document": {"file_id": "d", "file_name": "..x.pdf"}}));
        assert_eq!(
            dot.map(|b| b.kept_name(&digest, 0)).as_deref(),
            Some("abababababababab-x.pdf")
        );
        let file = Attachment {
            name: b.name.clone(),
            media_type: b.media_type.clone(),
            bytes: 92_000_000,
            digest: digest.clone(),
            kept_at: Some("/w/incoming/abababababababab-Reuni_n_1_2.m4a".into()),
        };
        let message = Incoming {
            conversation: ConversationId::new("c"),
            author: daimon_core::model::Author::Human {
                id: daimon_core::ids::HumanId::new("1"),
            },
            surface: daimon_core::model::Surface::Telegram,
            kind: InputKind::Text,
            text: String::new(),
            attachments: Vec::new(),
            return_address: daimon_core::model::ReturnAddress {
                surface: daimon_core::model::Surface::Telegram,
                conversation: "c".into(),
                message: None,
            },
            audience: daimon_core::model::Audience::Everyone,
            dedup: None,
            envelope: None,
            wake: daimon_core::model::WakeClass::Evidence,
        };
        let why = "the harness of this conversation takes no sound".to_string();
        let got = Got::Kept {
            file: file.clone(),
            said: None,
            why,
        };
        let (message, told) = finish(message, &b, got);
        let message = message.unwrap_or_else(|| panic!("dropped"));
        // The model's note is not for a person; their own words are, a note
        // that they quote too, and one of a file that is not listed.
        let (files, note) = (&message.attachments[..], &message.text);
        assert_eq!(without_note(note, files), "");
        let theirs = format!("Mirá\n{note}");
        assert_eq!(without_note(&theirs, files), "Mirá");
        assert_eq!(without_note(&format!("{theirs}\n{note}"), files), theirs);
        for (text, files) in [
            (&*format!("{theirs} ¿qué es?"), files),
            (&*format!("Dice {note}"), files),
            (&*theirs, &[]),
        ] {
            assert_eq!(without_note(text, files), text);
        }
        assert_eq!(message.attachments, [file]);
        assert!(
            message
                .text
                .contains("/w/incoming/abababababababab-Reuni_n_1_2.m4a")
        );
        assert!(message.text.contains(&digest) && message.text.contains("3600 seconds"));
        assert_eq!(
            told.as_deref(),
            Some("📎 Reunión 1/2 · 92.0 MB → incoming/abababababababab-Reuni_n_1_2.m4a")
        );
    }

    #[test]
    fn every_reason_is_told_in_spanish_too() {
        for why in [
            STOPPED,
            NOT_TWICE,
            "this entry failed while it read it",
            "you stopped the conversation before it was",
            "this entry does not know how far it came with it; send it again",
            "the harness of this conversation is given only pictures and sound",
            "the harness of this conversation takes no such picture",
            "it is not the picture it says",
            "the harness of this conversation takes no sound",
            "the harness of this conversation does not start",
            "it could not be downloaded; send it again",
            "Telegram does not give it",
            "this entry has nobody to write it down",
            "it cannot be decoded, or is longer than two minutes",
            "nothing is heard in it",
            NOT_WRITTEN,
            CANNOT_BEGIN,
            LOST,
            CHANGED,
        ] {
            assert_ne!(spanish(why), why, "{why}");
        }
        assert_eq!(
            spanish("it arrived incomplete (100 of 500000 bytes); send it again"),
            "llegó incompleto (100 de 500000 bytes); envialo de nuevo"
        );
        assert_eq!(
            spanish("it is over 50.0 MB, more than a harness is given"),
            "pesa más de 50.0 MB, más de lo que se le da a un harness"
        );
        assert_eq!(
            spanish(
                "it is longer than two minutes, and the harness of this conversation takes no sound"
            ),
            "dura más de dos minutos, y el harness de esta conversación no acepta sonido"
        );
        assert_eq!(spanish("it is over 2048 MB"), "pesa más de 2048 MB");
    }

    /// The review of #1850 (Sabio Astra): a copy changed in the workspace was
    /// replaced by the next copy of the same file.
    #[test]
    fn a_copy_changed_in_the_workspace_is_never_replaced() {
        let dir = std::env::temp_dir().join(format!("daimon-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("original");
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&from, b"the meeting").unwrap_or_else(|e| panic!("{e}"));
        let digest = daimon_core::files::digest(b"the meeting");
        let b = brought(&json!({"audio": {"file_id": "a", "file_name": "m.m4a"}}))
            .unwrap_or_else(|| panic!("no file"));
        let incoming = dir.join(INCOMING);
        let place = || {
            place(&from, &incoming, &b, &digest, &Stopped::default())
                .unwrap_or_else(|e| panic!("{e}"))
        };
        let first = place();
        assert_eq!(stat_mode(&first), 0o600);
        assert_eq!(place(), first, "the same copy is used again");
        std::fs::write(&first, b"my notes").unwrap_or_else(|e| panic!("{e}"));
        let second = place();
        assert_ne!(second, first);
        assert_eq!(
            std::fs::read(&first).ok().as_deref(),
            Some(&b"my notes"[..])
        );
        assert_eq!(
            std::fs::read(&second).ok().as_deref(),
            Some(&b"the meeting"[..])
        );
        assert_eq!(place(), second);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn stat_mode(path: &Path) -> u32 {
        std::fs::metadata(path).map_or(0, |m| m.permissions().mode() & 0o777)
    }

    /// The review of #1850 (Sabio Astra): what this entry leaves in `incoming/` is
    /// bounded, without what a waiting message needs or a person changed.
    #[test]
    fn the_copies_in_incoming_are_bounded() {
        let dir = std::env::temp_dir().join(format!("daimon-incoming-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let long_ago = SystemTime::now() - 3 * KEPT;
        let copy = |body: &[u8], name: &str, old: bool| {
            let hex = daimon_core::files::digest(body);
            let path = dir.join(format!("{}-{name}", &hex[7..23]));
            std::fs::write(&path, body).unwrap_or_else(|e| panic!("{e}"));
            if old {
                let f = std::fs::File::open(&path).and_then(|f| f.set_modified(long_ago));
                f.unwrap_or_else(|e| panic!("{e}"));
            }
            (path, hex)
        };
        let (oldest, _) = copy(b"oldest", "a", true);
        let (needed, needed_digest) = copy(b"needed", "b", true);
        let (changed, _) = copy(b"changed", "c", true);
        std::fs::write(&changed, b"by a person").unwrap_or_else(|e| panic!("{e}"));
        let f = std::fs::File::open(&changed).and_then(|f| f.set_modified(long_ago));
        f.unwrap_or_else(|e| panic!("{e}"));
        let (young, _) = copy(b"young", "d", false);
        let theirs = dir.join("notes.txt");
        std::fs::write(&theirs, b"theirs").unwrap_or_else(|e| panic!("{e}"));
        // The review of #1850 round 2 (Sabio Astra): a person's own partial
        // file is theirs, however old; only what this entry left in its
        // staging directory goes.
        let aged = |path: &Path, body: &[u8], old: bool| {
            std::fs::write(path, body).unwrap_or_else(|e| panic!("{e}"));
            if old {
                let f = std::fs::File::open(path).and_then(|f| f.set_modified(long_ago));
                f.unwrap_or_else(|e| panic!("{e}"));
            }
        };
        let notes = dir.join(".notes.part");
        aged(&notes, b"theirs, cut", true);
        std::fs::create_dir_all(dir.join(STAGING)).unwrap_or_else(|e| panic!("{e}"));
        let (cut, cutting) = (
            dir.join(STAGING).join("1.part"),
            dir.join(STAGING).join("2.part"),
        );
        aged(&cut, b"cut", true);
        aged(&cutting, b"cutting", false);
        // Needed again by the time it would go.
        let (asked, _) = copy(b"asked again", "e", true);
        let asked_hex = asked
            .file_name()
            .map(|n| n.to_string_lossy()[..16].to_string());
        let needed_set = [needed_digest].into_iter().collect();
        let still = |hex: &str| asked_hex.as_deref() == Some(hex);
        sweep_incoming(std::slice::from_ref(&dir), 1, &needed_set, &still);
        let left = [&oldest, &needed, &changed, &young, &theirs, &asked].map(|p| p.exists());
        assert_eq!(left, [false, true, true, true, true, true]);
        let left = [&notes, &cut, &cutting].map(|p| p.exists());
        assert_eq!(left, [true, false, true]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The review of #1850 round 2 (Sabio Astra): a copy that cannot go (too
    /// young, or needed) is not read at all, so a pass is not spent on it.
    #[test]
    fn only_a_copy_that_may_go_is_read() {
        let dir = std::env::temp_dir().join(format!("daimon-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let body = vec![7u8; 32 << 20];
        let digest = daimon_core::files::digest(&body);
        let young = dir.join(format!("{}-young", &digest[7..23]));
        std::fs::write(&young, &body).unwrap_or_else(|e| panic!("{e}"));
        let mut other = body.clone();
        other[0] = 8;
        let pending_digest = daimon_core::files::digest(&other);
        let needed = dir.join(format!("{}-needed", &pending_digest[7..23]));
        std::fs::write(&needed, &other).unwrap_or_else(|e| panic!("{e}"));
        let long_ago = SystemTime::now() - 3 * KEPT;
        let f = std::fs::File::open(&needed).and_then(|f| f.set_modified(long_ago));
        f.unwrap_or_else(|e| panic!("{e}"));
        // What this thread read, as the kernel counts it.
        let read = || {
            let io = std::fs::read_to_string("/proc/thread-self/io").unwrap_or_default();
            let line = io
                .lines()
                .find_map(|l| l.strip_prefix("rchar: ").map(str::to_string));
            line.and_then(|n| n.trim().parse::<u64>().ok())
                .unwrap_or_else(|| panic!("no /proc/thread-self/io"))
        };
        let before = read();
        let needed_set = [pending_digest].into_iter().collect();
        sweep_incoming(std::slice::from_ref(&dir), 1, &needed_set, &|_| false);
        let spent = read() - before;
        assert!(spent < 1 << 20, "{spent} bytes read");
        assert!(young.exists() && needed.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The review of #1850 round 3 (Sabio Astra): a file went from its
    /// receipt to its original in the core between the two reads of what is
    /// needed, and was needed by neither. Moving before both, or between
    /// them, it is needed.
    #[test]
    fn a_file_moving_from_its_receipt_to_the_core_is_needed() {
        let dir = std::env::temp_dir().join(format!("daimon-moving-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let file = Attachment {
            name: "m.pdf".into(),
            media_type: "application/pdf".into(),
            bytes: 4,
            digest: "sha256:abcd".into(),
            kept_at: Some("/w/incoming/abcd-m.pdf".into()),
        };
        let receipt = dir.join("7.json");
        let got = Got::Kept {
            file,
            said: None,
            why: "w".into(),
        };
        let write = || {
            write(
                &receipt,
                json!(Step::Done(got.clone())).to_string().as_bytes(),
            )
        };
        let core: BTreeSet<String> = ["sha256:abcd".to_string()].into_iter().collect();
        // Between the reads: the core does not have it yet when asked, and the
        // receipt goes right after.
        write().unwrap_or_else(|e| panic!("{e}"));
        let between = needed_in(&dir, || {
            let _ = std::fs::remove_file(&receipt);
            Some(BTreeSet::new())
        });
        assert!(
            between.is_some_and(|n| n.contains("sha256:abcd")),
            "between the reads"
        );
        // Before both.
        let before = needed_in(&dir, || Some(core.clone()));
        assert!(
            before.is_some_and(|n| n.contains("sha256:abcd")),
            "before both"
        );
        // A receipt that cannot be read answers nothing.
        std::fs::write(&receipt, b"{").unwrap_or_else(|e| panic!("{e}"));
        assert!(needed_in(&dir, || Some(core.clone())).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The review of #1850 round 3 (Sabio Astra): a message took an old copy
    /// over the bound while the sweep made its last check, and the copy its
    /// receipt named was then removed. Taking a copy and letting one go
    /// exclude each other: the message gets a copy that is there.
    #[test]
    fn a_copy_is_never_removed_as_a_message_takes_it() {
        let dir = std::env::temp_dir().join(format!("daimon-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("original");
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&from, b"the meeting").unwrap_or_else(|e| panic!("{e}"));
        let digest = daimon_core::files::digest(b"the meeting");
        let b = brought(&json!({"audio": {"file_id": "a", "file_name": "m.m4a"}}))
            .unwrap_or_else(|| panic!("no file"));
        let incoming = dir.join(INCOMING);
        let old = place(&from, &incoming, &b, &digest, &Stopped::default())
            .unwrap_or_else(|e| panic!("{e}"));
        let long_ago = SystemTime::now() - 3 * KEPT;
        let f = std::fs::File::open(&old).and_then(|f| f.set_modified(long_ago));
        f.unwrap_or_else(|e| panic!("{e}"));
        // A reader takes it as the sweep asks for the last time.
        let taken = Arc::new(Mutex::new(None));
        let reader = Mutex::new(None);
        let still = |_: &str| {
            let (from, incoming, b, digest) =
                (from.clone(), incoming.clone(), b.clone(), digest.clone());
            let taken = taken.clone();
            let (done, finished) = std::sync::mpsc::channel();
            *reader.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(std::thread::spawn(move || {
                    let _held = adopting();
                    let at = place(&from, &incoming, &b, &digest, &Stopped::default());
                    *taken.lock().unwrap_or_else(PoisonError::into_inner) = at.ok();
                    let _ = done.send(());
                }));
            // It has taken it, or waits until the sweep is done.
            let _ = finished.recv_timeout(Duration::from_millis(500));
            false
        };
        sweep_incoming(std::slice::from_ref(&incoming), 1, &BTreeSet::new(), &still);
        let reader = reader.lock().unwrap_or_else(PoisonError::into_inner).take();
        let reader = reader.unwrap_or_else(|| panic!("never asked"));
        reader.join().unwrap_or_else(|_| panic!("reader"));
        let at = taken.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let at = at.unwrap_or_else(|| panic!("nothing taken"));
        assert_eq!(
            std::fs::read(&at).ok().as_deref(),
            Some(&b"the meeting"[..]),
            "{}",
            at.display()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The review of #1850 round 2 (Sabio Astra): an earlier copy stopped
    /// after its name was linked and before its partial file went. That file
    /// is the published copy, which a person then moved aside and edited: the
    /// next copy under the freed name must not write into it.
    #[test]
    fn a_partial_left_linked_to_a_copy_is_never_written_again() {
        let dir = std::env::temp_dir().join(format!("daimon-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("original");
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&from, b"the meeting").unwrap_or_else(|e| panic!("{e}"));
        let digest = daimon_core::files::digest(b"the meeting");
        let b = brought(&json!({"audio": {"file_id": "a", "file_name": "m.m4a"}}))
            .unwrap_or_else(|| panic!("no file"));
        let incoming = dir.join(INCOMING);
        let place = || {
            place(&from, &incoming, &b, &digest, &Stopped::default())
                .unwrap_or_else(|e| panic!("{e}"))
        };
        let first = place();
        let name = first.file_name().unwrap_or_default().to_string_lossy();
        // Every name a partial of it had or may have had.
        let mut left = vec![incoming.join(format!(".{name}.part"))];
        left.extend((0..4).map(|n| incoming.join(STAGING).join(format!("{n}.part"))));
        let _ = std::fs::create_dir_all(incoming.join(STAGING));
        for part in &left {
            std::fs::hard_link(&first, part).unwrap_or_else(|e| panic!("{e}"));
        }
        let moved = dir.join("moved.m4a");
        std::fs::rename(&first, &moved).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&moved, b"my edits").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(place(), first, "the freed name is used");
        assert_eq!(
            std::fs::read(&moved).ok().as_deref(),
            Some(&b"my edits"[..])
        );
        assert_eq!(
            std::fs::read(&first).ok().as_deref(),
            Some(&b"the meeting"[..])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_picture_is_what_its_content_says() {
        for (body, is) in [
            (&b"\x89PNG\r\n\x1a\n."[..], Some(PNG)),
            (b"\xff\xd8\xff.", Some(JPEG)),
            (b"GIF89a.", Some(GIF)),
            (b"RIFF\0\0\0\0WEBP.", Some(WEBP)),
            (b"RIFF\0\0\0\0WAVE.", None),
            (b"", None),
        ] {
            assert_eq!(picture_type(body), is, "{body:?}");
        }
    }

    #[test]
    fn the_largest_size_of_a_photo_that_fits_is_taken() {
        let size = |id: &str, n: u64| json!({"file_id": id, "file_size": n});
        let sizes = [
            size("s", 1),
            size("m", MAX_PICTURE),
            size("l", MAX_PICTURE + 1),
        ];
        let got = brought(&json!({ "photo": sizes }));
        assert_eq!(got.map(|b| b.file_id).as_deref(), Some("m"));
    }

    #[test]
    fn only_a_finished_transcript_is_what_was_said() {
        assert_eq!(said(br#"{"text": " hola "}"#).as_deref(), Some("hola"));
        let long = json!({ "text": "a".repeat(16_001) }).to_string();
        for out in [
            r#"{"text": "ho", "final": false}"#,
            r#"{"text": "ho", "partial": true}"#,
            r#"{"text": " "}"#,
            "hola",
            &long,
        ] {
            assert_eq!(said(out.as_bytes()), None, "{out:.40}");
        }
    }

    #[test]
    fn a_command_is_bounded_in_time_and_size_and_leaves_nothing_behind() {
        let sh = |script: &str, most: u64| {
            let mut c = tied("sh");
            c.args(["-c", script]);
            run(c, most, Duration::from_millis(500), &Stopped::default())
        };
        assert_eq!(sh("printf abc", 3).as_deref(), Some(&b"abc"[..]));
        assert_eq!(sh("printf abcd", 3), None);
        assert_eq!(sh("printf abc; exit 1", 3), None);
        let start = Instant::now();
        assert_eq!(sh("printf abc; sleep 20 & sleep 20", 3), None);
        assert_eq!(sh("exec >&-; sleep 20", 3), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_secret_of_the_relay_is_for_its_user_only() {
        let path = std::env::temp_dir().join(format!("daimon-secret-{}", std::process::id()));
        let given = |text: &str, mode: u32| {
            let mode = std::fs::Permissions::from_mode(mode);
            let set = std::fs::write(&path, text);
            set.and_then(|()| std::fs::set_permissions(&path, mode))
                .unwrap_or_else(|e| panic!("{e}"));
            secret(&path).ok()
        };
        let good = "s".repeat(32);
        assert_eq!(given(&format!("{good}\n"), 0o600), Some(good.clone()));
        assert_eq!(given(&good, 0o640), None);
        assert_eq!(given("short", 0o600), None);
        assert_eq!(given(&format!("{good}\r\nX: y"), 0o600), None);
        let _ = std::fs::remove_file(&path);
        assert!(secret(&path).is_err());
    }

    #[test]
    fn a_stop_ends_a_command_and_lets_none_start() {
        let stopped = Stopped::default();
        let long = || {
            let mut c = tied("sh");
            c.args(["-c", "sleep 20 & sleep 20"]);
            run(c, 3, Duration::from_secs(20), &stopped)
        };
        let start = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                stopped.set();
            });
            assert_eq!(long(), None);
        });
        assert_eq!(long(), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// An entry that ends between the journal's confirmation of an item and
    /// the removal of its receipt leaves it: the next one removes it at its
    /// start, and keeps those of the items that still wait.
    #[test]
    fn the_receipt_of_a_settled_item_goes_at_the_next_start() {
        let dir = std::env::temp_dir().join(format!("daimon-left-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap_or_else(|e| panic!("{e}"));
        let names = ["2.json", "12.json", "2.json.part"];
        for name in names {
            std::fs::write(dir.join(name), "{}").unwrap_or_else(|e| panic!("{e}"));
        }
        left_behind(&dir, |seq| seq == 12);
        assert_eq!(names.map(|n| dir.join(n).exists()), [false, true, true]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_goes_a_day_after_it_was_last_needed() {
        let dir = std::env::temp_dir().join(format!("daimon-sweep-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap_or_else(|e| panic!("{e}"));
        let long_ago = SystemTime::now() - 3 * KEPT;
        let names = ["needed", "needed.jpg", "old", "old.jpg"];
        for name in names {
            let made = std::fs::File::create(dir.join(name));
            let made = made.and_then(|f| f.set_modified(long_ago));
            made.unwrap_or_else(|e| panic!("{e}"));
        }
        let left = || names.map(|n| dir.join(n).exists());
        sweep(&dir, |name| name == "needed");
        assert_eq!(left(), [true, true, false, false]);
        // Nobody needs it now: its day begins at the last look that did.
        sweep(&dir, |_| false);
        assert_eq!(left(), [true, true, false, false]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
