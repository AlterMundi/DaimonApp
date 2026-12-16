//! The pictures and the voice a Telegram message brings (#1554).
//!
//! Each is downloaded once, through the relay, into a private directory where
//! it is named by its SHA-256, and goes to the turn as an attachment of its
//! message when the harness declares that it takes it. A voice message is written
//! down by the command the old engine uses (`[voice]` of its configuration), after
//! the same checks; what it wrote is shown to the person. This happens beside
//! the ingress loop: the conversation's later messages wait for it and a Stop
//! does not. What cannot be read is told, never dropped.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use daimon_core::engine::Incoming;
use daimon_core::files::digest;
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_core::model::{Attachment, InputKind};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::{Config, call};

/// The largest picture that goes in a prompt.
const MAX_PICTURE: u64 = 4 * 1024 * 1024;
/// The largest file Telegram lets a bot download.
const MAX_FILE: u64 = 20 * 1024 * 1024;
/// The longest speech that is written down.
const MAX_SECONDS: u64 = 120;
const RATE: u64 = 16_000;
const PNG: &str = "image/png";
const JPEG: &str = "image/jpeg";
const GIF: &str = "image/gif";
const WEBP: &str = "image/webp";
/// How long a file stays once no waiting message carries it.
const KEPT: Duration = Duration::from_secs(24 * 3600);
/// How much of a transcript the person is shown.
const SHOWN: usize = 1_800;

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
    })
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
}

/// The message as the conversation gets it, when anything is left of it, and
/// what the person is told.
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
            message.attachments = vec![file];
            (Some(message), None)
        }
        Got::Speech(said, file) => {
            let mut told: String = said.chars().take(SHOWN).collect();
            if told.len() < said.len() {
                told.push_str(" [...]");
            }
            message.kind = InputKind::VoiceTranscript;
            message.text = if caption {
                format!("{}\n{said}", message.text)
            } else {
                said
            };
            message.attachments = file.into_iter().collect();
            let told = format!("Automatic voice transcript:\n{told}");
            (Some(message), Some(told))
        }
        Got::Nothing(why) if caption => {
            message.text = format!(
                "[A Telegram {what} came with this message and was not read: {why}.]\n{}",
                message.text
            );
            let told = format!(
                "[The {what} was not read: {why}. Only its caption reached the conversation.]"
            );
            (Some(message), Some(told))
        }
        Got::Nothing(why) => (None, Some(format!("[The {what} was not read: {why}.]"))),
    }
}

/// The files being read, by journal item.
pub(crate) struct Media {
    reader: Reader,
    jobs: BTreeMap<u64, JoinHandle<Got>>,
}

impl Media {
    pub fn new(handle: &HostHandle, config: &Config) -> Self {
        Self {
            reader: Reader {
                handle: handle.clone(),
                config: config.clone(),
            },
            jobs: BTreeMap::new(),
        }
    }

    /// What became of the file of an item; `None` while it is being read.
    pub fn take(&mut self, seq: u64, brought: &Brought) -> Option<Got> {
        let job = self.jobs.entry(seq).or_insert_with(|| {
            let (reader, brought) = (self.reader.clone(), brought.clone());
            std::thread::spawn(move || reader.read(seq, &brought))
        });
        if !job.is_finished() {
            return None;
        }
        let failed = |_| Got::Nothing("this entry failed while it read it".into());
        let job = self.jobs.remove(&seq)?;
        Some(job.join().unwrap_or_else(failed))
    }

    /// A Stop came after it: nobody waits for it any more.
    pub fn stopped(&mut self, seq: u64) -> Got {
        self.jobs.remove(&seq);
        Got::Nothing("you stopped the conversation before it was".into())
    }

    /// The item is settled: its receipt is not needed.
    pub fn settled(&self, seq: u64) {
        let _ = std::fs::remove_file(self.reader.receipt(seq));
    }
}

/// Where an item is, written down so that a restart neither downloads a file
/// nor has speech written down a second time.
#[derive(Serialize, Deserialize)]
enum Step {
    /// The command was started.
    Asked,
    Done(Got),
}

#[derive(Clone)]
struct Reader {
    handle: HostHandle,
    config: Config,
}

impl Reader {
    fn receipt(&self, seq: u64) -> PathBuf {
        self.config.dir.join("media").join(format!("{seq}.json"))
    }

    fn read(&self, seq: u64, brought: &Brought) -> Got {
        let receipt = self.receipt(seq);
        let known = std::fs::read(&receipt).ok();
        match known.and_then(|b| serde_json::from_slice(&b).ok()) {
            Some(Step::Done(got)) => return got,
            Some(Step::Asked) => {
                return Got::Nothing(
                    "this entry stopped while it was written down, which is not asked twice".into(),
                );
            }
            None => self.sweep(),
        }
        let got = match brought.kind {
            Kind::Picture => self.picture(brought),
            Kind::Voice => self.voice(brought, &receipt),
            Kind::Audio => self.audio(brought),
            Kind::Other => Err("only pictures and sound are".into()),
        };
        let got = got.unwrap_or_else(Got::Nothing);
        if let Err(e) = write(
            &receipt,
            &json!(Step::Done(got.clone())).to_string().into_bytes(),
        ) {
            eprintln!("daimon-entry: {}: {e}", receipt.display());
        }
        got
    }

    /// Removes what nobody needs any more.
    fn sweep(&self) {
        let Some(needed) = call(&self.handle, |core, _| core.attached()) else {
            return;
        };
        let now = SystemTime::now();
        for dir in [self.config.attachments(), self.config.dir.join("media")] {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                // Adapters give a picture a second name there, with its ending.
                let name = PathBuf::from(entry.file_name());
                let name = name.file_stem().unwrap_or_default().to_string_lossy();
                let name = format!("sha256:{name}");
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > KEPT));
                if old && !needed.contains(&name) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    fn picture(&self, b: &Brought) -> Result<Got, String> {
        // One that takes any picture opens what it is not shown as a file.
        let any = self.taken("image/*")?;
        if !any && !self.taken(&b.media_type)? {
            return Err("the harness of this conversation takes no such picture".into());
        }
        let body = self.download(b, if any { MAX_FILE } else { MAX_PICTURE })?;
        let media_type = match picture_type(&body) {
            Some(is) if any || self.taken(is)? => is,
            None if any && [PNG, JPEG, GIF, WEBP].contains(&b.media_type.as_str()) => {
                "application/octet-stream"
            }
            None if any => &b.media_type,
            _ => return Err("it is not the picture it says".into()),
        };
        self.keep(b, media_type, &body).map(|(a, _)| Got::File(a))
    }

    fn audio(&self, b: &Brought) -> Result<Got, String> {
        if !self.taken(&b.media_type)? {
            return Err("the harness of this conversation takes no sound".into());
        }
        let body = self.download(b, MAX_FILE)?;
        let (file, _) = self.keep(b, &b.media_type, &body)?;
        Ok(Got::File(file))
    }

    fn voice(&self, b: &Brought, receipt: &Path) -> Result<Got, String> {
        let taken = self.taken(&b.media_type)?;
        if b.seconds > MAX_SECONDS {
            return if taken {
                self.audio(b)
            } else {
                Err("it is longer than two minutes".into())
            };
        }
        let (file, path) = self.keep(b, &b.media_type, &self.download(b, MAX_FILE)?)?;
        let said = self.transcribe(&path, receipt);
        if !taken {
            let _ = std::fs::remove_file(&path);
        }
        Ok(Got::Speech(said?, Some(file).filter(|_| taken)))
    }

    /// Whether the harness takes files of this type, once it has said so.
    fn taken(&self, media_type: &str) -> Result<bool, String> {
        for _ in 0..240 {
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

    /// Telegram's file. Reading it again changes nothing, so a failure that
    /// may pass is tried again.
    fn download(&self, b: &Brought, most: u64) -> Result<Vec<u8>, String> {
        let large = || format!("it is over {} MB", most / (1024 * 1024));
        if b.bytes > most {
            return Err(large());
        }
        let url = format!("{}/downloadFile", self.config.telegram);
        let ask = json!({ "file_id": b.file_id }).to_string();
        for wait in [1, 4, 0] {
            let wait_for = Duration::from_secs(60);
            match http::post(&url, "application/json", ask.as_bytes(), wait_for) {
                Sent::Answered { status: 200, body } if body.len() as u64 > most => {
                    return Err(large());
                }
                Sent::Answered { status: 200, body } => return Ok(body),
                Sent::Answered { status, .. } if status < 500 && status != 429 => {
                    return Err("Telegram does not give it".into());
                }
                _ => std::thread::sleep(Duration::from_secs(wait)),
            }
        }
        Err("it could not be downloaded; send it again".into())
    }

    /// Keeps a file under its own digest, for this user only.
    fn keep(
        &self,
        b: &Brought,
        media_type: &str,
        body: &[u8],
    ) -> Result<(Attachment, PathBuf), String> {
        let digest = digest(body);
        let hex = digest.trim_start_matches("sha256:");
        let path = self.config.attachments().join(hex);
        write(&path, body).map_err(|e| format!("it could not be kept ({e})"))?;
        let file = Attachment {
            name: b.name.clone(),
            media_type: media_type.into(),
            bytes: body.len() as u64,
            digest,
        };
        Ok((file, path))
    }

    /// Speech as text, as the old engine takes it: the whole clip is decoded
    /// first and silence is not sent; the command runs once, and what it did
    /// not finish is not asked again.
    fn transcribe(&self, path: &Path, receipt: &Path) -> Result<String, String> {
        let voice = self.config.voice.as_ref();
        let voice = voice.ok_or("this entry has nobody to write it down")?;
        let (program, args) = voice
            .transcription_command
            .split_first()
            .ok_or("this entry has nobody to write it down")?;
        let mut decode = Command::new("ffmpeg");
        decode.args(["-v", "error", "-nostdin", "-i"]).arg(path);
        decode.args(["-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "pipe:1"]);
        let sound = run(decode, MAX_SECONDS * RATE * 4, Duration::from_secs(15))
            .ok_or("it cannot be decoded, or is longer than two minutes")?;
        let loud = |v: &[u8]| {
            let v = <[u8; 4]>::try_from(v).map_or(0.0, f32::from_le_bytes);
            v.is_finite() && v.abs() >= 0.0001
        };
        if !sound.chunks_exact(4).any(loud) {
            return Err("nothing is heard in it".into());
        }
        write(receipt, json!(Step::Asked).to_string().as_bytes())
            .map_err(|e| format!("this entry cannot write ({e})"))?;
        let mut command = Command::new(program);
        command.args(args).arg(path);
        let wait = Duration::from_secs(voice.timeout_seconds);
        run(command, 64 * 1024, wait)
            .and_then(|out| said(&out))
            .ok_or_else(|| "it could not be written down; send it again or write it".into())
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
fn write(path: &Path, body: &[u8]) -> std::io::Result<()> {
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
    std::fs::rename(part, path)
}

/// What a command writes, when it ends well in time with no more than `most`
/// bytes. Nothing it started outlives it.
fn run(mut command: Command, most: u64, wait: Duration) -> Option<Vec<u8>> {
    let end = Instant::now() + wait;
    command.process_group(0);
    command.stdin(Stdio::null()).stderr(Stdio::null());
    let mut child = command.stdout(Stdio::piped()).spawn().ok()?;
    let mut stdout = child.stdout.take()?.take(most + 1);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let read = stdout.read_to_end(&mut out);
        let _ = tx.send(read.ok().map(|_| out));
    });
    let out = rx.recv_timeout(wait).ok().flatten();
    let out = out.filter(|o| o.len() as u64 <= most);
    let mut well = false;
    while out.is_some() && Instant::now() < end {
        if let Ok(Some(status)) = child.try_wait() {
            well = status.success();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    let _ = child.wait();
    out.filter(|_| well)
}

#[cfg(test)]
mod tests {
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
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            run(c, most, Duration::from_millis(500))
        };
        assert_eq!(sh("printf abc", 3).as_deref(), Some(&b"abc"[..]));
        assert_eq!(sh("printf abcd", 3), None);
        assert_eq!(sh("printf abc; exit 1", 3), None);
        let start = Instant::now();
        assert_eq!(sh("printf abc; sleep 20 & sleep 20", 3), None);
        assert_eq!(sh("exec >&-; sleep 20", 3), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
