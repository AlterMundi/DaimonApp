//! The voice in both directions: what the daimon said read aloud
//! (`speech.read`), and what the person said written down (`voice.submit`).
//!
//! Neither is done here. Who reads is the program that reads for every surface
//! (`scripts/speech_render.py`), and who writes down is the one of the
//! conversations (`scripts/interaction_asr.py`). Each keeps what it did, so
//! asking again for the same part or the same recording does it once.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::grants::sha256;
use crate::program::run;

/// The largest sound of one part.
const SOUND: u64 = 8 * 1024 * 1024;
/// The most that a program says of what it did.
const SAID: u64 = 64 * 1024;
/// The longest recording, in seconds, and how it is listened to: samples of
/// four bytes.
const SECONDS: u64 = 120;
const RATE: u64 = 16_000;
/// The longest text of a recording, in bytes.
const WORDS: usize = 16_000;

/// Who reads aloud.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reads {
    /// The program, without what it is asked.
    pub command: Vec<String>,
    /// The voices, by what an app calls them, and the file that says how each
    /// one is made.
    pub voices: BTreeMap<String, PathBuf>,
    /// The one that reads. Another one reads only if the person asks for it.
    pub voice: String,
    /// How long a part may take, in seconds.
    #[serde(default = "part")]
    pub timeout_seconds: u64,
}

/// Who writes down what is said.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hears {
    /// The program; it gets the path of the recording after this.
    pub command: Vec<String>,
    /// How long it may take, in seconds.
    #[serde(default = "recording")]
    pub timeout_seconds: u64,
}

const fn part() -> u64 {
    65
}

const fn recording() -> u64 {
    60
}

/// A part read aloud.
#[derive(Debug)]
pub(crate) struct Sound {
    pub(crate) audio: Vec<u8>,
    pub(crate) sha256: String,
    /// Where the next part begins, in characters. None: it was the last.
    pub(crate) next: Option<u64>,
    /// Who read it.
    pub(crate) provider: String,
}

impl Reads {
    /// The voice that an app asks for, or the usual one.
    pub(crate) fn named<'a>(&'a self, asked: Option<&'a str>) -> Option<&'a str> {
        let name = asked.unwrap_or(&self.voice);
        self.voices.contains_key(name).then_some(name)
    }

    /// Another voice, for when one cannot read.
    pub(crate) fn other(&self, than: &str) -> Option<&str> {
        self.voices.keys().map(String::as_str).find(|v| *v != than)
    }

    /// The part of a text that begins at a character. `of` is what the text is
    /// of: the same part of the same one is made once.
    pub(crate) async fn read(
        &self,
        voice: &str,
        of: &str,
        text: &str,
        offset: u64,
    ) -> Result<Sound, String> {
        let route = self.voices.get(voice).ok_or("there is no such voice")?;
        let asked = json!({"scope": of, "text": text, "offset": offset}).to_string();
        let args = ["--part".as_ref(), "--binding".as_ref(), route.as_os_str()];
        let wait = Duration::from_secs(self.timeout_seconds);
        let said = run(&self.command, &args, asked.as_bytes(), SAID, wait).await?;
        let said: Value = serde_json::from_slice(&said).map_err(|e| e.to_string())?;
        let (path, digest) = (said["audio_path"].as_str(), said["audio_sha256"].as_str());
        let (path, digest) = path.zip(digest).ok_or("it does not say where it is")?;
        let about = tokio::fs::metadata(path).await.map_err(|e| e.to_string())?;
        if !about.is_file() || about.len() > SOUND {
            return Err("what it says is not a part".into());
        }
        let audio = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
        if sha256(&audio) != digest {
            return Err("its sound is not the one that it says".into());
        }
        Ok(Sound {
            audio,
            sha256: digest.to_owned(),
            next: said["next_offset"].as_u64(),
            provider: (said["provider"].as_str().unwrap_or(voice)).to_owned(),
        })
    }
}

/// Why a recording has no words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mute {
    /// For the person: nothing that they can do again changes it.
    Told(&'static str),
    /// It could not be written down, and why: for the record.
    Failed(String),
}

impl Hears {
    /// The words of a recording.
    pub(crate) async fn words(&self, audio: &[u8]) -> Result<String, Mute> {
        let failed = |e: std::io::Error| Mute::Failed(format!("a recording: {e}"));
        let mut kept = tempfile::NamedTempFile::new().map_err(failed)?;
        kept.write_all(audio).map_err(failed)?;
        kept.flush().map_err(failed)?;
        if !heard(kept.path()).await? {
            return Err(Mute::Told("nothing is heard in the recording"));
        }
        let args: [&OsStr; 1] = [kept.path().as_os_str()];
        let wait = Duration::from_secs(self.timeout_seconds);
        let said = run(&self.command, &args, &[], SAID, wait).await;
        let said: Value = serde_json::from_slice(&said.map_err(Mute::Failed)?)
            .map_err(|e| Mute::Failed(e.to_string()))?;
        let text = said["text"].as_str().unwrap_or_default().trim();
        let whole = said["final"] != false && said["partial"] != true;
        if whole && (1..=WORDS).contains(&text.len()) {
            Ok(text.to_owned())
        } else {
            Err(Mute::Failed("it gave no whole text".into()))
        }
    }
}

/// Whether anything sounds in it. Silence is not sent: who writes down makes up
/// words for it.
async fn heard(path: &Path) -> Result<bool, Mute> {
    let decode = ["ffmpeg", "-v", "error", "-nostdin", "-i"].map(str::to_owned);
    let args = ["-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "pipe:1"];
    let mut all = vec![path.as_os_str()];
    all.extend(args.iter().map(OsStr::new));
    let most = SECONDS * RATE * 4;
    let sound = run(&decode, &all, &[], most, Duration::from_secs(15)).await;
    let sound = sound.map_err(|why| {
        eprintln!("daimon-reception: a recording: {}", why.escape_debug());
        Mute::Told("the recording cannot be read, or is longer than two minutes")
    })?;
    Ok(sound.chunks_exact(4).any(|v| {
        let v = <[u8; 4]>::try_from(v).map_or(0.0, f32::from_le_bytes);
        v.is_finite() && v.abs() >= 0.0001
    }))
}

#[cfg(test)]
#[path = "../tests/unit/voice.rs"]
pub(crate) mod tests;
