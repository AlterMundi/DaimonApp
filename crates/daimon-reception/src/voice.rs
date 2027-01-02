//! What the daimon said, read aloud (`speech.read`).
//!
//! It is not done here: who reads is the program that reads for every surface
//! (`scripts/speech_render.py`), which keeps what it did, so asking again for the
//! same part does it once. What the person said is written down by the entry of
//! the conversation that it is for.
//!
//! Which voice it is, the person chooses: how their daimon sounds is of the home and
//! not of a device. There is one place for it. Where the web still reads too, that is
//! the file that it reads with ([`Reads::route`]): who changes it by hand changes it for
//! the apps, and the person for the web. Without the web it is kept here ([`Chosen`]),
//! and another one that reads asks this door for it: nobody has a copy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::grants::{Unknown, read, sha256, write};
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
    /// one is made. The person chooses among these.
    pub voices: BTreeMap<String, Voice>,
    /// The one that reads until the person chooses.
    pub voice: String,
    /// The file that the web of this home reads with, which says how its voice is
    /// made. While it is named here it is the one that reads here too.
    #[serde(default)]
    pub route: Option<PathBuf>,
    /// What each one says to be heard before it is chosen.
    #[serde(default = "sample")]
    pub sample: String,
    /// How long a part may take, in seconds.
    #[serde(default = "part")]
    pub timeout_seconds: u64,
}

const fn part() -> u64 {
    65
}

fn sample() -> String {
    "Hello. This is how I sound when I read to you.".into()
}

/// The file that says how a voice is made, and how a person calls it, if it is not
/// by its name here.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Voice {
    /// By its name.
    Made(PathBuf),
    /// By another one.
    Called {
        /// The file.
        made: PathBuf,
        /// How a person calls it.
        label: String,
    },
}

impl Voice {
    fn made(&self) -> &Path {
        match self {
            Self::Made(made) | Self::Called { made, .. } => made,
        }
    }
}

/// The voice that the person chose: with which device, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Chosen {
    pub(crate) voice: String,
    /// What the device is called, as the person accepted it. Empty: it was changed
    /// by hand, and who did it is not known.
    pub(crate) by: String,
    /// In seconds since 1970: when it was chosen, or when that change was seen.
    pub(crate) at: i64,
}

impl Chosen {
    /// Whether the person chose it, and with what.
    pub(crate) fn by_them(&self) -> bool {
        !self.by.is_empty()
    }
}

/// How the one that the web reads with is called when it is none of the voices here.
const OTHER: &str = "";
/// Where it is kept, in the folder of the door.
const CHOSEN: &str = "voice.json";
/// Who writes it at the same time waits: the last one stays.
static ONE: Mutex<()> = Mutex::new(());

impl Chosen {
    /// None: the person did not choose.
    fn of(state: &Path) -> Result<Option<Self>, Unknown> {
        match read(&state.join(CHOSEN)) {
            Ok(kept) => (serde_json::from_value(Value::from(kept)))
                .map(Some)
                .map_err(|e| Unknown::Now(format!("{CHOSEN}: {e}"))),
            Err(Unknown::Nobody) => Ok(None),
            Err(why) => Err(why),
        }
    }

    pub(crate) fn keep(&self, reads: &Reads, state: &Path) -> Result<(), Unknown> {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(route) = &reads.route {
            let voice = reads.voices.get(&self.voice).ok_or(Unknown::Nobody)?;
            write(route, &read(voice.made())?)?;
        }
        self.write(reads, state)
    }

    /// With how a person calls it: the entry of the general conversation reads this
    /// file, to tell the daimon how it sounds.
    fn write(&self, reads: &Reads, state: &Path) -> Result<(), Unknown> {
        let called = reads.all().find(|(name, _)| *name == self.voice);
        let called = called.map_or("", |(_, label)| label);
        let all = json!({"voice": self.voice, "called": called, "by": self.by, "at": self.at});
        write(&state.join(CHOSEN), all.as_object().unwrap_or(&Map::new()))
    }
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
    /// The voice that an app asks for, or the one that reads.
    pub(crate) fn named<'a>(
        &'a self,
        asked: Option<&'a str>,
        chosen: Option<&'a Chosen>,
    ) -> Option<&'a str> {
        let name = asked.unwrap_or_else(|| self.reads(chosen));
        let is = self.voices.contains_key(name) || asked.is_none() && name == OTHER;
        is.then_some(name)
    }

    /// What was chosen: by the person, or by who changed the file of the web by hand,
    /// which has no device nor hour.
    pub(crate) fn chosen(&self, state: Option<&Path>) -> Result<Option<Chosen>, Unknown> {
        let kept = state.map_or(Ok(None), Chosen::of);
        let Some(route) = &self.route else {
            return kept;
        };
        let now = match read(route) {
            Ok(now) => now,
            Err(Unknown::Nobody) => return kept,
            Err(why) => return Err(why),
        };
        let its = |voice: &Voice| read(voice.made()).is_ok_and(|made| made == now);
        let named = self.voices.iter().find(|(_, voice)| its(voice));
        let voice = named.map_or(OTHER, |(name, _)| name);
        // who chose is told only of the one that reads
        let kept = kept.unwrap_or_default().filter(|kept| kept.voice == voice);
        Ok(Some(kept.unwrap_or_else(|| Chosen {
            voice: voice.to_owned(),
            by: String::new(),
            at: 0,
        })))
    }

    /// The same, and a change by hand is written down as it is seen, with this moment:
    /// what is kept here is always the one that reads.
    pub(crate) fn noticed(
        &self,
        state: Option<&Path>,
        now: i64,
    ) -> Result<Option<Chosen>, Unknown> {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut chosen = self.chosen(state)?;
        if let (Some(state), Some(new)) = (state, chosen.as_mut().filter(|c| c.at == 0)) {
            new.at = now;
            if let Err(why) = new.write(self, state) {
                eprintln!("daimon-reception: the voice that reads now was not written: {why:?}");
            }
        }
        Ok(chosen)
    }

    /// The one that reads: what the person chose, while the home has it.
    pub(crate) fn reads<'a>(&'a self, chosen: Option<&'a Chosen>) -> &'a str {
        chosen
            .map(|c| c.voice.as_str())
            .filter(|name| self.voices.contains_key(*name) || *name == OTHER)
            .unwrap_or(&self.voice)
    }

    /// Those that there are, and how a person calls each one.
    pub(crate) fn all(&self) -> impl Iterator<Item = (&str, &str)> {
        self.voices.iter().map(|(name, voice)| match voice {
            Voice::Made(_) => (name.as_str(), name.as_str()),
            Voice::Called { label, .. } => (name.as_str(), label.as_str()),
        })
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
        let route = match &self.route {
            Some(route) if voice == OTHER => route,
            _ => (self.voices.get(voice).map(Voice::made)).ok_or("there is no such voice")?,
        };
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
