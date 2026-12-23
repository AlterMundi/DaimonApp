//! The first phase of a start: everything that this topic needs is read,
//! opened and checked, and nothing of it is changed. Its stores are opened as
//! the start opens them, by the same code ([`crate::open_core`]), on private
//! copies. What passes is what the start goes on with: there is no other
//! account of what a start needs.
//!
//! `daimon-entry check CONFIG` is this phase alone. The entry that runs a
//! topic has the release that `current` names do it before it leaves.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use daimon_core::Store;
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
use rustix::fs::{Access, access};
use serde_json::json;

use crate::identity::Identity;
use crate::release::{Lists, Release, load, resolved};
use crate::{
    Config, EntryLauncher, alerts, body, door, media, operator, publication, role, rollback,
};

/// What a start goes on with.
pub(crate) struct Start {
    pub control: Option<String>,
    pub standing: Option<Arc<Identity>>,
    /// Why no standing identity can be served: the start refuses, and opens
    /// its episode first (#1848).
    pub identity: Result<(), String>,
    pub publication: Option<(daimon_publication::PublicationConfig, PathBuf)>,
    /// What the configuration or a list names of this release and is not
    /// there, or an adapter that cannot run. An entry serves without it and
    /// says so; nobody leaves for it.
    pub lacks: Vec<String>,
}

impl Start {
    pub fn of(path: &Path, config: &Config, release: Option<&Release>) -> Result<Self, String> {
        let private = Private(rollback::private_dir()?);
        Self::within(path, config.clone(), release, &private.0)
    }

    fn within(
        path: &Path,
        mut config: Config,
        release: Option<&Release>,
        private: &Path,
    ) -> Result<Self, String> {
        let live = config.dir.clone();
        if live.exists() {
            enters(&live)?;
            writes(&live.join("core.sqlite"))?;
        }
        writes(&config.flag_store)?;
        if let Some(file) = &config.relay_secret {
            media::secret(file)?;
        }
        let control = operator::control_secret(&config)?;
        // A role whose duties cannot be read refuses the start.
        if let Some(role) = &config.role {
            role.duties()?;
        }
        // So does a body orientation or a DMK writer that is not valid.
        body::check(&config)?;
        let mut lacks = Vec::new();
        if let Some(release) = release {
            let lists = Lists::copy(&mut config, release, private)?;
            for file in std::iter::once(path).chain(lists.copies()) {
                release.missing(&resolved(file, Some(release))?, &mut lacks);
            }
            lacks.dedup();
        }
        let mut launcher = EntryLauncher::of(&config)?;
        lacks.extend(
            launcher
                .adapters
                .values()
                .filter_map(|a| program(&a.program)),
        );
        launcher.state_dir = private.join("adapter");
        launcher.check()?;

        let key = ConversationKey::new(&config.conversation.id);
        let flags = private.join("flag.sqlite");
        rollback::copy(&config.flag_store, &flags)?;
        let store = FlagStore::open(&flags).map_err(|e| e.to_string())?;
        let held = held(&store, &key)?;
        let standing = config
            .standing_identity
            .as_ref()
            .map(|file| Arc::new(Identity::new(file, &config.dir)));
        let identity = standing.as_ref().map(|i| i.check()).transpose();
        let core = private.join("core.sqlite");
        rollback::copy(&live.join("core.sqlite"), &core)?;
        if held {
            // What the handover brings is not here yet.
            Store::open(&core).map_err(|e| e.to_string())?;
        } else if let Ok(text) = &identity {
            let mut at_rest = crate::core_config(&config);
            // Its files are the running entry's.
            at_rest.adapter.outputs = None;
            let mut core = crate::open_core(&core, at_rest)?;
            let text = role::compose(&config, text.clone());
            crate::set_home(&mut core, &config, text, &launcher.harnesses())?;
        }

        if config.alerts.is_some() {
            alerts::load(&config)?;
        }
        if let Some(app) = &config.app_stream {
            crate::stream::Writer::new(&app.store, &config.human, &config.conversation.id)?;
        }
        let publication = publication::configured(
            config.matrix_publication.as_ref(),
            config.publication_socket.as_ref(),
        )?;
        if let Some((cfg, _)) = &publication {
            publication::check(cfg, &config.human)?;
        }
        for socket in config.door.iter().chain(&config.publication_socket) {
            door::place(socket)?;
        }
        // The entry that is about to leave has it.
        match TcpListener::bind(&config.status) {
            Err(e) if e.kind() != std::io::ErrorKind::AddrInUse => {
                return Err(format!("status {}: {e}", config.status));
            }
            _ => {}
        }
        writes(&config.ready_file)?;
        Ok(Self {
            control,
            standing,
            identity: identity.map(|_| ()),
            publication,
            lacks,
        })
    }
}

/// Why an adapter's program cannot run.
fn program(path: &Path) -> Option<String> {
    access(path, Access::EXEC_OK)
        .err()
        .map(|e| format!("{}: {e}", path.display()))
}

/// Removed with what it holds.
pub(crate) struct Private(pub PathBuf);

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One writer: the flag must name this core the owner before it serves, or a
/// handover must be moving the conversation here (a held start: true).
pub(crate) fn held(store: &FlagStore, key: &ConversationKey) -> Result<bool, String> {
    let owner = store.owner(key).map_err(|e| e.to_string())?;
    let moving = store.handover(key).map_err(|e| e.to_string())?;
    match (&owner.engine, &moving) {
        (Engine::New, None) => Ok(false),
        (Engine::New, Some(_)) => Err(format!("{key} has a handover in progress")),
        (Engine::Old, Some(h)) if h.to == Engine::New => Ok(true),
        (Engine::Old, _) => Err(format!(
            "the engine flag names {} the owner of {key}; assign it to new, or move it here by R2 (runbook)",
            owner.engine
        )),
    }
}

/// A directory where files can be made.
fn enters(dir: &Path) -> Result<(), String> {
    access(dir, Access::WRITE_OK | Access::EXEC_OK).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Whether a start can write this file, as it does: over the one that is
/// there, or a new one.
pub(crate) fn writes(file: &Path) -> Result<(), String> {
    match std::fs::OpenOptions::new().write(true).open(file) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let dir = file.parent().filter(|d| !d.as_os_str().is_empty());
            enters(dir.unwrap_or(Path::new(".")))
        }
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// `daimon-entry check <config.json>`. Prints `{"ok", "release",
/// "problems"}`; exit status 0 when it can start.
pub(crate) fn cli(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-entry check <config.json>");
        return 2;
    };
    let (path, release) = (Path::new(path), Release::here());
    let problems = check(path, release.as_ref());
    let ok = problems.is_empty();
    println!(
        "{}",
        json!({ "ok": ok, "release": release.as_ref().map(Release::name), "problems": problems })
    );
    i32::from(!ok)
}

pub(crate) fn check(path: &Path, release: Option<&Release>) -> Vec<String> {
    let config = load(path, release).map_err(|e| format!("bad config: {e}"));
    match config.and_then(|c| Start::of(path, &c, release)) {
        Err(e) => vec![e],
        Ok(start) => {
            let mut problems = start.lacks;
            problems.extend(start.identity.err());
            problems
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/start.rs"]
mod tests;
