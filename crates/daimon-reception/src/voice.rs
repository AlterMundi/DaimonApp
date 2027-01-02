//! What the daimon said, read aloud (`speech.read`).
//!
//! It is not done here: who reads is the program that reads for every surface
//! (`scripts/speech_render.py`), which keeps what it did, so asking again for the
//! same part does it once. What the person said is written down by the entry of
//! the conversation that it is for.
//!
//! Which voice it is, the person chooses: how their daimon sounds is of the home and
//! not of a device. It is kept here ([`Chosen`]), and another one that reads asks this
//! door for it. While the web reads too, the file that it reads with is beside it
//! ([`Voices::route`]): a voice that the web can read with that file is put there, so it
//! sounds the same; one of another provider is not, because the web has it apart and
//! would not start. Who changes that file by hand chooses for the apps.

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
    pub voices: BTreeMap<String, PathBuf>,
    /// The one that reads until the person chooses.
    pub voice: String,
    /// How long a part may take, in seconds.
    #[serde(default = "part")]
    pub timeout_seconds: u64,
    /// What an earlier release does not know, which is not in the same file.
    #[serde(skip)]
    pub more: Voices,
}

/// What else is said of the voices, in a file of its own beside the configuration
/// ([`VOICES`]): a release that does not know it takes a configuration with more in it
/// for a wrong one, and does not open.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Voices {
    /// The file that the web of this home reads with.
    pub route: Option<PathBuf>,
    /// What each one says to be heard before it is chosen.
    pub sample: Option<String>,
    /// How a person calls a voice, if it is not by its name.
    pub labels: BTreeMap<String, String>,
}

/// Where it is, in the folder of the configuration.
const VOICES: &str = "voices.json";
/// What one says, if nobody says what.
const SAMPLE: &str = "Hello. This is how I sound when I read to you.";

const fn part() -> u64 {
    65
}

/// What a file says, or None where there is none. One that is there and cannot be used is
/// not taken for none: another voice would read, and nobody chose it.
fn there(path: &Path) -> Result<Option<Map<String, Value>>, Unknown> {
    match read(path) {
        Err(Unknown::Nobody) if std::fs::symlink_metadata(path).is_ok() => {
            Err(Unknown::Now(format!("{} cannot be used", path.display())))
        }
        Err(Unknown::Nobody) => Ok(None),
        read => read.map(Some),
    }
}

/// What tells one file of the web from the same one changed.
fn mark(web: &Map<String, Value>) -> String {
    sha256(Value::from(web.clone()).to_string())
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
    /// What the web read with then, if it did. It stands while that does not change.
    #[serde(default, skip_serializing)]
    pub(crate) web: Option<String>,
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
        let kept = there(&state.join(CHOSEN))?;
        (kept.map(|kept| serde_json::from_value(Value::from(kept))))
            .transpose()
            .map_err(|e| Unknown::Now(format!("{CHOSEN}: {e}")))
    }

    /// The person chose it. The web reads with it too where its file can say it: one of
    /// another provider it has apart, and it goes on with its own.
    pub(crate) fn keep(mut self, reads: &Reads, state: &Path) -> Result<Self, Unknown> {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let made = reads.voices.get(&self.voice).ok_or(Unknown::Nobody)?;
        self.web = None;
        if let Some(route) = &reads.more.route
            && let Some(mut web) = there(route)?
        {
            let gone = || Unknown::Now(format!("{} is not there", made.display()));
            let made = there(made)?.ok_or_else(gone)?;
            if made.get("provider") == web.get("provider") && made != web {
                write(route, &made)?;
                web = made;
            }
            self.web = Some(mark(&web));
        }
        self.write(reads, state)?;
        Ok(self)
    }

    /// With how a person calls it: the entry of the general conversation reads this
    /// file, to tell the daimon how it sounds.
    fn write(&self, reads: &Reads, state: &Path) -> Result<(), Unknown> {
        let called = reads.all().find(|(name, _)| *name == self.voice);
        let called = called.map_or("", |(_, label)| label);
        let mut all = json!({"voice": self.voice, "called": called, "by": self.by, "at": self.at});
        if let Some(web) = &self.web {
            all["web"] = web.as_str().into();
        }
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

    /// What was chosen: by the person, or by who changed the file of the web by hand
    /// after that, which has no device nor hour.
    pub(crate) fn chosen(&self, state: Option<&Path>) -> Result<Option<Chosen>, Unknown> {
        let kept = state.map_or(Ok(None), Chosen::of)?;
        let now = self.more.route.as_deref().map_or(Ok(None), there)?;
        let Some(now) = now else {
            return Ok(kept);
        };
        let web = Some(mark(&now));
        let has = |one: &Chosen| one.voice == OTHER || self.voices.contains_key(&one.voice);
        if let Some(kept) = kept.filter(|kept| kept.web == web && has(kept)) {
            return Ok(Some(kept));
        }
        let its = |made: &Path| read(made).is_ok_and(|made| made == now);
        let named = self.voices.iter().find(|(_, made)| its(made));
        Ok(Some(Chosen {
            voice: named.map_or(OTHER, |(name, _)| name).to_owned(),
            by: String::new(),
            at: 0,
            web,
        }))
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
        let label = |name| self.more.labels.get(name).unwrap_or(name).as_str();
        (self.voices.keys()).map(move |name| (name.as_str(), label(name)))
    }

    /// What each one says to be heard.
    pub(crate) fn sample(&self) -> &str {
        self.more.sample.as_deref().unwrap_or(SAMPLE)
    }

    /// Reads what else is said of the voices beside the configuration, if it is.
    pub(crate) fn beside(&mut self, config: &Path) -> Result<(), String> {
        let path = config.with_file_name(VOICES);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let more: Voices =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let unknown = more.labels.keys().find(|n| !self.voices.contains_key(*n));
        if let Some(name) = unknown {
            return Err(format!("{}: there is no voice {name}", path.display()));
        }
        self.more = more;
        Ok(())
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
        let route = match &self.more.route {
            Some(route) if voice == OTHER => route,
            _ => self.voices.get(voice).ok_or("there is no such voice")?,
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
