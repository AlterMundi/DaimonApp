//! What is done about an outage of the one way to Telegram (#1787).
//!
//! - **The Gateway does not answer.** No conversation writes on Telegram then.
//!   The person is told by this process, which is the one that still can: once
//!   when it has lasted [`LASTS`], and once when it is over. A restart for a
//!   release is shorter and says nothing.
//! - **This process hangs without ending.** The service manager restarts it
//!   (`WatchdogSec=` of its unit): it is told that all is well only while both
//!   loops go round.
//!
//! An outage is one record on the disk, written before it is told, so a run
//! that ends in the middle neither tells it twice nor forgets that it is over.
use super::{GATEWAY_CLIENT_API, delivery};
use crate::{config::HumanRequestLanguage, telegram::TelegramClient};
use anyhow::{Context, Result};
use daimon_client::delivery::{Failed, Message, Outcome, Words};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    convert::Infallible,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::time::{sleep, timeout};

/// How long an outage lasts before it is told.
const LASTS: Duration = Duration::from_secs(60);
/// How often the Gateway is asked, and how long its answer is waited for.
const EVERY: Duration = Duration::from_secs(5);
/// How long a loop may take to go round: longer than the longest upload and
/// the longest wait for Telegram.
const ROUND: Duration = Duration::from_secs(300);

/// That a loop goes round.
#[derive(Clone)]
pub(super) struct Round {
    began: Instant,
    /// Milliseconds since it began; the largest for one that rests for good.
    last: Arc<AtomicU64>,
}

impl Round {
    pub(super) fn new() -> Self {
        Self {
            began: Instant::now(),
            last: Arc::default(),
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX - 1)
    }

    /// It went round once more.
    pub(super) fn again(&self) {
        self.last.store(self.now(), Relaxed);
    }

    /// It does nothing more, and that is right.
    pub(super) fn rests(&self) {
        self.last.store(u64::MAX, Relaxed);
    }

    fn is_going(&self, longest: Duration) -> bool {
        u128::from(self.now().saturating_sub(self.last.load(Relaxed))) < longest.as_millis()
    }
}

/// Tells the service manager that all is well while it is. Where the unit
/// asks for no watchdog it does nothing.
pub(super) async fn keep(rounds: [Round; 2]) -> Infallible {
    let every = std::env::var("WATCHDOG_USEC").ok();
    let every = every.and_then(|usec| usec.parse().ok());
    let socket = std::env::var_os("NOTIFY_SOCKET");
    let (Some(every), Some(socket)) = (every.map(Duration::from_micros), socket) else {
        return std::future::pending().await;
    };
    keep_at(rounds, every / 3, Path::new(&socket), ROUND).await
}

async fn keep_at(
    rounds: [Round; 2],
    every: Duration,
    manager: &Path,
    longest: Duration,
) -> Infallible {
    let mut told = false;
    loop {
        if rounds.iter().all(|round| round.is_going(longest)) {
            if let Err(error) = well(manager)
                && !std::mem::replace(&mut told, true)
            {
                tracing::warn!("The service manager is not told that Telegram is served: {error}");
            }
        } else {
            tracing::error!("A loop of the Telegram transport does not go round");
        }
        sleep(every.max(Duration::from_millis(1))).await;
    }
}

fn well(manager: &Path) -> std::io::Result<()> {
    use std::os::{
        linux::net::SocketAddrExt as _,
        unix::{
            ffi::OsStrExt as _,
            net::{SocketAddr, UnixDatagram},
        },
    };
    let to = match manager.as_os_str().as_bytes() {
        [b'@', name @ ..] => SocketAddr::from_abstract_name(name)?,
        _ => SocketAddr::from_pathname(manager)?,
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(b"WATCHDOG=1", &to).map(|_| ())
}

/// An outage of the Gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Outage {
    /// Since when (ms).
    since: u64,
    told: bool,
}

/// Asks the Gateway whether it is there, and tells the person of an outage.
pub(super) struct Gateway<'a> {
    pub socket: &'a Path,
    pub client: &'a TelegramClient,
    /// The person's own conversation with the bot.
    pub person: i64,
    pub language: HumanRequestLanguage,
}

impl Gateway<'_> {
    pub(super) async fn watch(&self) -> Infallible {
        let mut unwritten = false;
        loop {
            let there = self.answers().await;
            if let Err(error) = self.look(there, now(), LASTS).await {
                if !std::mem::replace(&mut unwritten, true) {
                    tracing::warn!("An outage of the Gateway cannot be told: {error:#}");
                }
            } else {
                unwritten = false;
            }
            sleep(EVERY).await;
        }
    }

    /// Any answer says that it is there: this asks for nothing, and it is
    /// refused.
    async fn answers(&self) -> bool {
        let asked = json!({"gateway_client": {"api": GATEWAY_CLIENT_API, "client": ""}});
        let answer = crate::control_client::request(self.socket, asked);
        matches!(timeout(EVERY, answer).await, Ok(Ok(_)))
    }

    fn record(&self) -> PathBuf {
        let mut name = self.socket.as_os_str().to_owned();
        name.push(".outage");
        name.into()
    }

    async fn look(&self, there: bool, now: u64, lasts: Duration) -> Result<()> {
        let record = self.record();
        let outage = read(&record)?;
        match (there, outage) {
            (true, None) => Ok(()),
            (true, Some(outage)) => {
                std::fs::remove_file(&record)?;
                let minutes = now.saturating_sub(outage.since).div_ceil(60_000).max(1);
                if outage.told && !self.tell(&self.back(minutes)).await {
                    write(&record, outage)?;
                }
                Ok(())
            }
            // A clock that went back begins it again.
            (false, None) => write(
                &record,
                Outage {
                    since: now,
                    told: false,
                },
            ),
            (false, Some(outage)) if outage.since > now => write(
                &record,
                Outage {
                    since: now,
                    ..outage
                },
            ),
            (false, Some(outage)) => {
                let long = u128::from(now - outage.since) >= lasts.as_millis();
                if !outage.told && long {
                    write(
                        &record,
                        Outage {
                            told: true,
                            ..outage
                        },
                    )?;
                    if !self.tell(self.down()).await {
                        write(&record, outage)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// False: Telegram proved that it did not show it, so it can be told again.
    async fn tell(&self, text: &str) -> bool {
        let at = json!({"chat_id": self.person});
        let message = Message {
            words: Words {
                text: text.into(),
                made_of: Vec::new(),
            },
            quiet: true,
            ..Default::default()
        };
        let outcome = match delivery::send(self.client, at, &message).await {
            Ok(_) => return true,
            Err(error) => delivery::failed(&error),
        };
        tracing::warn!(?outcome, "What was said of an outage of the Gateway");
        !matches!(
            outcome,
            Outcome::Failed {
                failure: Failed::Later,
                ..
            }
        )
    }

    fn down(&self) -> &'static str {
        match self.language {
            HumanRequestLanguage::Es => {
                "⚙️ Aviso del sistema: el Gateway no responde desde hace un minuto. Mientras tanto ninguna conversación escribe ni recibe por Telegram, tampoco la que lo esté arreglando. Lo que digan llega cuando vuelva, una sola vez. El trabajo se puede seguir en la app Daimon."
            }
            HumanRequestLanguage::En => {
                "⚙️ System notice: the Gateway has not answered for a minute. Meanwhile no conversation writes or receives on Telegram, not even the one repairing it. What they say arrives once it is back, once. The work can be followed in the Daimon app."
            }
        }
    }

    fn back(&self, minutes: u64) -> String {
        match self.language {
            HumanRequestLanguage::Es => format!(
                "⚙️ Aviso del sistema: el Gateway volvió a responder, después de {minutes} min. Ahora llega lo que había quedado esperando."
            ),
            HumanRequestLanguage::En => format!(
                "⚙️ System notice: the Gateway answers again, after {minutes} min. What was waiting arrives now."
            ),
        }
    }
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX))
}

/// A record that cannot be read is of no outage.
fn read(record: &Path) -> Result<Option<Outage>> {
    match std::fs::read(record) {
        Ok(raw) => Ok(serde_json::from_slice(&raw).ok()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("The record of an outage is not read"),
    }
}

fn write(record: &Path, outage: Outage) -> Result<()> {
    let mut new = record.as_os_str().to_owned();
    new.push(".new");
    std::fs::write(&new, serde_json::to_vec(&outage)?)
        .and_then(|()| std::fs::rename(&new, record))
        .context("The record of an outage is not written")
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
