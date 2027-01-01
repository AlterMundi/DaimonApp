//! What the daimon said, read aloud (`speech.read`).
//!
//! It is not done here: who reads is the program that reads for every surface
//! (`scripts/speech_render.py`), which keeps what it did, so asking again for the
//! same part does it once. What the person said is written down by the entry of
//! the conversation that it is for.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::grants::sha256;
use crate::program::run;

/// The largest sound of one part.
const SOUND: u64 = 8 * 1024 * 1024;
/// The most that a program says of what it did.
const SAID: u64 = 64 * 1024;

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

const fn part() -> u64 {
    65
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

#[cfg(test)]
#[path = "../tests/unit/voice.rs"]
mod tests;
