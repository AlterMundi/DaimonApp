//! # daimon-publication
//!
//! Signed conversation publications to the tribe (#1829): one implementation
//! of `dm.visibility.publication/v1` that the Gateway and the entry commit to.
//!
//! The Matrix body's native journal asks its owner's App to publish an
//! exchange to a configured surface and audience (`[interaction.
//! matrix_publication]` in the Gateway, `matrix_publication` in a new-core
//! entry). The owner retains the exact immutable request in an
//! audience-protected journal, commits a receipt body, and only then signs it
//! with the owner's Ed25519 custody. A repeated request returns the same
//! signed receipt; a conflicting one is refused; confirmed copies are retired
//! a day after their native deadline in bounded batches behind a constant
//! per-conversation deadline fence, so a retired request can never be
//! published again, also after a clock rollback. Unknown or pending
//! acknowledgments stay pinned. The protocol and its evidence are described
//! in daimon-matrix `docs/portable-human-visibility.md`.
//!
//! What differs between the engines is only how a conversation is named in
//! its store (the Gateway's `sessions.id` and native binding, the entry's
//! own conversation and core session) and what pauses admission (a Stop, a
//! maintenance writer, a handover). Callers resolve those and pass them in;
//! the tables, the checks, the signing and the retention are here.

#![forbid(unsafe_code)]

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

pub mod hold;

/// Most parts one conversation retains.
pub const MAX_PARTS: i64 = 4096;
/// Most bytes one conversation retains.
pub const MAX_BYTES: i64 = 64 * 1024 * 1024;
/// Largest request.
pub const MAX_REQUEST: usize = 65536;
/// Confirmed technical copies remain readable for a day after native expiry.
/// Unknown/pending acknowledgments are never retired by this clock.
pub const RETAIN_MS: i64 = 24 * 60 * 60 * 1000;
/// Most rows one commit or retirement retires.
pub const RETIRE_BATCH: i64 = 64;

/// Whether a value is a canonical (lowercase, hyphenated) UUID.
pub fn canonical_uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}

/// Whether a value is a lowercase hex SHA-256.
pub fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
}

fn now_ms() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

/// The owner-selected publication resource: surface, audience and the
/// signing custody (a 32-byte Ed25519 seed, mode 0600, owned by this user).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationConfig {
    /// The owner-selected conversation resource.
    pub surface_ref: String,
    /// The sorted, unique, nonempty audience.
    pub audience: Vec<String>,
    /// The seed's absolute path.
    pub signing_key_file: PathBuf,
}

impl PublicationConfig {
    /// Checks the resource's bounds.
    pub fn validate(&self) -> Result<()> {
        let bounded = |s: &str| !s.is_empty() && s.chars().count() <= 256;
        anyhow::ensure!(
            bounded(&self.surface_ref)
                && !self.audience.is_empty()
                && self.audience.len() <= 256
                && self.audience.iter().all(|s| bounded(s))
                && self.audience.windows(2).all(|v| v[0] < v[1])
                && serde_json::to_vec(&self.audience)?.len() <= 32768
                && self.signing_key_file.is_absolute(),
            "Invalid selected publication resource"
        );
        Ok(())
    }

    /// The signing key, read from its custody.
    #[cfg(unix)]
    pub fn signer(&self) -> Result<Ed25519KeyPair> {
        use rustix::fs::{Mode, OFlags};
        use std::os::unix::fs::MetadataExt as _;
        self.validate()?;
        let fd = rustix::fs::open(
            &self.signing_key_file,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)
        .context("Publication signing custody unavailable")?;
        let mut file = std::fs::File::from(fd);
        let m = file.metadata()?;
        anyhow::ensure!(
            m.is_file()
                && m.uid() == rustix::process::geteuid().as_raw()
                && m.mode().trailing_zeros() >= 6
                && m.len() == 32,
            "Unsafe publication signing custody"
        );
        let mut seed = [0u8; 32];
        file.read_exact(&mut seed)?;
        let key = Ed25519KeyPair::from_seed_unchecked(&seed);
        seed.fill(0);
        key.map_err(|_| anyhow::anyhow!("Invalid publication signing custody"))
    }

    /// The signing key, read from its custody.
    #[cfg(not(unix))]
    pub fn signer(&self) -> Result<Ed25519KeyPair> {
        bail!("Owner publication requires Unix custody")
    }

    /// The public descriptor the Matrix body pins (`conversation-journal/v1`).
    pub fn descriptor(&self) -> Result<Value> {
        let key = self.signer()?;
        Ok(
            json!({"kind":"conversation-journal/v1","surface_ref":self.surface_ref,
            "audience":self.audience,"receipt_key":URL_SAFE_NO_PAD.encode(key.public_key().as_ref())}),
        )
    }
}

/// One part of a publication, as the native journal binds it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationRequest {
    /// `dm.visibility.publication/v1`.
    pub schema: String,
    /// `UUIDv5` of the binding, deadline and part index.
    pub publication_id: String,
    /// The native obligation digest.
    pub binding_sha256: String,
    /// The immutable native deadline.
    pub not_after_ms: i64,
    /// The selected surface.
    pub surface_ref: String,
    /// The selected audience.
    pub audience: Vec<String>,
    /// This part.
    pub part_index: u32,
    /// Of this many.
    pub part_count: u32,
    /// The complete part text.
    pub text: String,
}

impl PublicationRequest {
    /// Checks the part against the selected resource and its own identity.
    pub fn validate(&self, cfg: &PublicationConfig) -> Result<()> {
        cfg.validate()?;
        let id = Uuid::parse_str(&self.publication_id)?;
        let expected = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "dm:visibility:{}:{}:{}",
                self.binding_sha256, self.not_after_ms, self.part_index
            )
            .as_bytes(),
        );
        anyhow::ensure!(
            self.schema == "dm.visibility.publication/v1"
                && canonical_uuid(&self.publication_id)
                && id == expected
                && hash(&self.binding_sha256)
                && (1..(1i64 << 52)).contains(&self.not_after_ms)
                && self.surface_ref == cfg.surface_ref
                && self.audience == cfg.audience
                && (1..=32).contains(&self.part_count)
                && self.part_index < self.part_count
                && !self.text.is_empty()
                && self.text.len() <= 16384
                && serde_json::to_vec(self)?.len() <= MAX_REQUEST,
            "Publication differs from selected resource or exact bounded part"
        );
        Ok(())
    }
}

/// Explicit owner completion of a pinned, already-started multipart obligation.
/// The inner original request and its deterministic identity never change.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationCompletion {
    /// `dm.visibility.publication-completion/v1`.
    pub schema: String,
    /// The one retained recovery id.
    pub recovery_id: String,
    /// When the window opens.
    pub issued_at_ms: i64,
    /// When it closes (at most 60 s later).
    pub expires_at_ms: i64,
    /// The original part, unchanged.
    pub request: PublicationRequest,
}

impl PublicationCompletion {
    fn control(&self) -> Result<String> {
        anyhow::ensure!(
            self.schema == "dm.visibility.publication-completion/v1"
                && canonical_uuid(&self.recovery_id)
                && self.request.not_after_ms <= self.issued_at_ms
                && self.issued_at_ms < self.expires_at_ms
                && self.expires_at_ms < (1i64 << 52)
                && self.expires_at_ms.saturating_sub(self.issued_at_ms) <= 60000,
            "Invalid finite publication completion"
        );
        Ok(canonical(
            &json!({"schema":self.schema,"recovery_id":self.recovery_id,
            "issued_at_ms":self.issued_at_ms,"expires_at_ms":self.expires_at_ms}),
        ))
    }
}

/// The JSON Matrix signs: sorted, compact UTF-8, regardless of serde feature
/// unification.
pub fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!("{}:{}", Value::from(key.as_str()), canonical(&map[key])))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        _ => value.to_string(),
    }
}

/// The request's SHA-256 over its canonical JSON.
pub fn publication_digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(canonical(value).as_bytes()))
}

/// The receipt body with its signature (canonical unpadded base64url of the
/// Ed25519 signature over the body's canonical JSON).
pub fn signed(body: &Value, key: &Ed25519KeyPair) -> Value {
    let mut receipt = body.clone();
    receipt["signature"] =
        json!(URL_SAFE_NO_PAD.encode(key.sign(canonical(body).as_bytes()).as_ref()));
    receipt
}

/// The conversation a publication belongs to, as the caller's store names
/// it: the paired human, the conversation's row and its current native
/// binding (a retained publication answers only to the same binding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// The paired human.
    pub human: i64,
    /// The conversation (`entry_session`).
    pub session: i64,
    /// Its current native binding.
    pub binding: String,
}

/// Creates or upgrades the publication journal on a connection.
pub fn init(database: &mut Connection) -> Result<()> {
    let conn = database.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS conversation_matrix_publications(
         sequence INTEGER PRIMARY KEY AUTOINCREMENT,publication_id TEXT NOT NULL UNIQUE,human_id INTEGER NOT NULL,entry_session INTEGER NOT NULL REFERENCES sessions(id),
         binding TEXT NOT NULL,resource TEXT NOT NULL,receipt_key TEXT NOT NULL,request TEXT NOT NULL,
         request_sha256 TEXT NOT NULL,receipt TEXT,committed_at_ms INTEGER NOT NULL,
         not_after_ms INTEGER NOT NULL,confirmed_at_ms INTEGER);
         CREATE INDEX IF NOT EXISTS conversation_matrix_publication_owner
         ON conversation_matrix_publications(human_id,entry_session);
         CREATE TABLE IF NOT EXISTS conversation_matrix_publication_owed(sequence INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS conversation_matrix_publication_retention(
         human_id INTEGER NOT NULL,entry_session INTEGER NOT NULL REFERENCES sessions(id),
         retired_deadline_ms INTEGER NOT NULL,PRIMARY KEY(human_id,entry_session));")?;
    let mut migrate_group_ack = false;
    let mut migrate_completion_floor = false;
    for (table, column, statement) in [
        (
            "conversation_matrix_publications",
            "completion_json",
            "ALTER TABLE conversation_matrix_publications ADD COLUMN completion_json TEXT",
        ),
        (
            "conversation_matrix_publications",
            "group_ack_ms",
            "ALTER TABLE conversation_matrix_publications ADD COLUMN group_ack_ms INTEGER",
        ),
        (
            "conversation_matrix_publication_retention",
            "completion_floor_ms",
            "ALTER TABLE conversation_matrix_publication_retention ADD COLUMN completion_floor_ms INTEGER DEFAULT 0",
        ),
    ] {
        let exists: bool = conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name='{column}')"
            ),
            [],
            |r| r.get(0),
        )?;
        if !exists {
            conn.execute_batch(statement)?;
            migrate_group_ack |= column == "group_ack_ms";
            migrate_completion_floor |= column == "completion_floor_ms";
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS conversation_matrix_publication_group
        ON conversation_matrix_publications(human_id,entry_session,not_after_ms,json_extract(request,'$.binding_sha256'));")?;
    if migrate_completion_floor {
        conn.execute_batch("UPDATE conversation_matrix_publication_retention SET completion_floor_ms=retired_deadline_ms;")?;
    }
    if migrate_group_ack {
        // Before this upgrade, a partial ACK could retire only a prefix.
        // Keep surviving acknowledgment evidence; the fixed legacy floor
        // rejects groups whose acknowledged prefix was already deleted.
        conn.execute_batch("UPDATE conversation_matrix_publications AS p SET group_ack_ms=(
            SELECT min(a.confirmed_at_ms) FROM conversation_matrix_publications AS a
            WHERE a.human_id=p.human_id AND a.entry_session=p.entry_session AND a.not_after_ms=p.not_after_ms
            AND json_extract(a.request,'$.binding_sha256')=json_extract(p.request,'$.binding_sha256')
            AND a.confirmed_at_ms IS NOT NULL) WHERE p.group_ack_ms IS NULL;")?;
    }
    // Keep the fence inside SQLite so a compatible code rollback using the
    // predecessor's per-part UPDATE cannot bypass the new group invariant.
    conn.execute_batch("CREATE TRIGGER IF NOT EXISTS conversation_matrix_group_ack
        AFTER UPDATE OF confirmed_at_ms ON conversation_matrix_publications
        WHEN NEW.confirmed_at_ms IS NOT NULL BEGIN
        UPDATE conversation_matrix_publications SET group_ack_ms=COALESCE(group_ack_ms,NEW.confirmed_at_ms)
        WHERE human_id=NEW.human_id AND entry_session=NEW.entry_session AND not_after_ms=NEW.not_after_ms
        AND json_extract(request,'$.binding_sha256')=json_extract(NEW.request,'$.binding_sha256');
        END;")?;
    conn.commit()?;
    Ok(())
}

/// A journal of its own, for a host whose store has no `sessions` table (a
/// new-core entry): `sessions` names each conversation the journal serves
/// (the rows the journal's foreign keys refer to), then [`init`]. Returns
/// the conversation's row.
pub fn init_standalone(database: &mut Connection, conversation: &str) -> Result<i64> {
    database.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions(id INTEGER PRIMARY KEY, conversation TEXT NOT NULL UNIQUE);",
    )?;
    database.execute(
        "INSERT OR IGNORE INTO sessions(conversation) VALUES(?1)",
        [conversation],
    )?;
    let session = database.query_row(
        "SELECT id FROM sessions WHERE conversation=?1",
        [conversation],
        |r| r.get(0),
    )?;
    init(database)?;
    // The durable publication hold, a standalone journal's only (hold.rs).
    database.execute_batch(hold::SCHEMA)?;
    Ok(session)
}

/// Commits one part (or, with `completion`, a missing part of a pinned
/// multipart group) and returns its signed receipt.
///
/// In one immediate transaction: `resolve` names the conversation in the
/// caller's store; a publication already retained under the id answers with
/// its same signed receipt (or is refused if anything differs); otherwise
/// `admit` may refuse while admission is paused (a standalone journal's host
/// also asks [`hold::admits`] there), then the deadline, the
/// retirement fence and the capacity are checked, eligible confirmed copies
/// are retired, the request and its receipt body are committed, and only
/// then is the body signed. `clock` is the commit time (ms), the current
/// time when `None`.
pub fn commit(
    conn: &mut Connection,
    cfg: &PublicationConfig,
    request: &PublicationRequest,
    clock: Option<i64>,
    completion: Option<&PublicationCompletion>,
    resolve: impl FnOnce(&Transaction) -> Result<Owner>,
    admit: impl FnOnce(&Transaction) -> Result<()>,
) -> Result<Value> {
    request.validate(cfg)?;
    let completion_json = completion.map(PublicationCompletion::control).transpose()?;
    let key = cfg.signer()?;
    let public = URL_SAFE_NO_PAD.encode(key.public_key().as_ref());
    let not_after = request.not_after_ms;
    let request = serde_json::to_value(request)?;
    let raw = canonical(&request);
    let sha = publication_digest(&request);
    let id = request["publication_id"]
        .as_str()
        .context("Publication identity missing")?;
    let text = request["text"]
        .as_str()
        .context("Publication text missing")?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let at = clock.unwrap_or_else(now_ms);
    let Owner {
        human,
        session,
        binding,
    } = resolve(&tx)?;
    let prior: Option<(i64,i64,String,String,String,Option<String>)> = tx.query_row(
        "SELECT human_id,entry_session,binding,request,receipt_key,receipt FROM conversation_matrix_publications WHERE publication_id=?1",
        [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    if let Some((owner, own_session, old_binding, previous, old_key, receipt)) = prior {
        anyhow::ensure!(
            owner == human
                && own_session == session
                && old_binding == binding
                && previous == raw
                && old_key == public,
            "Existing publication belongs to another resource, binding, key or content"
        );
        let body: Value =
            serde_json::from_str(&receipt.context("Committed publication receipt unavailable")?)?;
        tx.commit()?;
        return Ok(signed(&body, &key));
    }
    admit(&tx)?;
    if let (Some(completion), Some(control)) = (completion, completion_json.as_deref()) {
        anyhow::ensure!(
            completion.issued_at_ms <= at && at < completion.expires_at_ms,
            "Publication completion window expired or not yet open"
        );
        validate_completion_anchor(
            &tx,
            human,
            session,
            (&binding, &public),
            cfg,
            &completion.request,
            control,
        )?;
    } else {
        anyhow::ensure!(
            at < not_after,
            "Fresh publication deadline expired; never republish a retired request"
        );
    }
    let retired: i64 = tx.query_row(
        "SELECT COALESCE((SELECT retired_deadline_ms
        FROM conversation_matrix_publication_retention WHERE human_id=?1 AND entry_session=?2),0)",
        params![human, session],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        not_after > retired || completion.is_some(),
        "Publication belongs to a retired deadline; never re-create it after clock rollback"
    );
    retire_on(&tx, human, session, at)?;
    let (count,bytes):(i64,i64) = tx.query_row(
        "SELECT count(*),COALESCE(sum(length(CAST(request AS BLOB))+COALESCE(length(CAST(receipt AS BLOB)),0)+COALESCE(length(CAST(completion_json AS BLOB)),0)),0)
         FROM conversation_matrix_publications WHERE human_id=?1 AND entry_session=?2",
        params![human,session],|r| Ok((r.get(0)?,r.get(1)?)))?;
    let len = |s: &str| i64::try_from(s.len()).unwrap_or(i64::MAX);
    anyhow::ensure!(
        count < MAX_PARTS
            && bytes
                .saturating_add(len(&raw))
                .saturating_add(completion_json.as_deref().map_or(0, len))
                .saturating_add(16384)
                <= MAX_BYTES,
        "Conversation publication storage capacity reached"
    );
    anyhow::ensure!(
        (0..(1i64 << 52)).contains(&at),
        "Publication commit time out of range"
    );
    tx.execute("INSERT INTO conversation_matrix_publications(publication_id,human_id,entry_session,binding,resource,receipt_key,request,request_sha256,committed_at_ms,not_after_ms,completion_json)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",params![id,human,session,binding,cfg.surface_ref,public,raw,sha,at,not_after,completion_json])?;
    let sequence = tx.last_insert_rowid();
    anyhow::ensure!(
        (1..(1i64 << 52)).contains(&sequence),
        "Publication sequence exhausted"
    );
    let body = json!({"schema":"dm.visibility.publication-receipt/v1","request_sha256":sha,
        "publication_id":id,"surface_ref":cfg.surface_ref,"audience":cfg.audience,
        "text_sha256":format!("{:x}",Sha256::digest(text.as_bytes())),
        "committed_at_ms":at,"sequence":sequence,"durable":true});
    tx.execute(
        "UPDATE conversation_matrix_publications SET receipt=?1 WHERE publication_id=?2",
        params![body.to_string(), id],
    )?;
    // Signing happens after the same immutable content/audience/receipt body commits.
    tx.commit()?;
    Ok(signed(&body, &key))
}

fn validate_completion_anchor(
    conn: &Connection,
    human: i64,
    session: i64,
    selected: (&str, &str),
    cfg: &PublicationConfig,
    request: &PublicationRequest,
    completion: &str,
) -> Result<()> {
    anyhow::ensure!(
        request.part_count > 1,
        "Multipart completion requires a retained anchor"
    );
    let mut query = conn.prepare(
        "SELECT request,binding,receipt_key,confirmed_at_ms,completion_json,group_ack_ms
        FROM conversation_matrix_publications WHERE human_id=?1 AND entry_session=?2
        AND json_extract(request,'$.binding_sha256')=?3 AND not_after_ms=?4 LIMIT 33",
    )?;
    let anchors = query
        .query_map(
            params![human, session, request.binding_sha256, request.not_after_ms],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    anyhow::ensure!(
        !anchors.is_empty() && anchors.len() < request.part_count as usize,
        "No incomplete pinned publication group"
    );
    let legacy_floor: i64 = conn.query_row(
        "SELECT COALESCE((SELECT completion_floor_ms
        FROM conversation_matrix_publication_retention WHERE human_id=?1 AND entry_session=?2),0)",
        params![human, session],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        request.not_after_ms > legacy_floor,
        "Publication may precede legacy partial retirement"
    );
    for (raw, old_binding, old_key, confirmed, prior_completion, group_ack) in anchors {
        let anchor: PublicationRequest = serde_json::from_str(&raw)?;
        anchor.validate(cfg)?;
        anyhow::ensure!(
            old_binding == selected.0
                && old_key == selected.1
                && anchor.part_count == request.part_count
                && anchor.part_index != request.part_index
                && confirmed.is_none()
                && group_ack.is_none()
                && prior_completion.as_deref().is_none_or(|p| p == completion),
            "Publication group changed, completed or belongs to another recovery"
        );
    }
    // A group with ANY acknowledged part was fully native-confirmed before
    // acknowledgment. Refuse missing rows there: they may already be retired.
    // The remaining unacknowledged group is pinned, even if another group's
    // later deadline advanced the conversation-wide retirement fence.
    Ok(())
}

/// Retires at most [`RETIRE_BATCH`] eligible confirmed copies at `at` behind the
/// conversation's deadline fence, in the caller's transaction; returns how many.
/// A publication with a part that a view is still owed stays whole.
pub fn retire_on(conn: &Connection, human: i64, session: i64, at: i64) -> Result<usize> {
    const ELIGIBLE: &str = "FROM conversation_matrix_publications AS p
        WHERE human_id=?1 AND entry_session=?2 AND confirmed_at_ms IS NOT NULL
        AND not_after_ms<=?3 AND confirmed_at_ms<=?3 AND NOT EXISTS (
        SELECT 1 FROM conversation_matrix_publication_owed AS o
        JOIN conversation_matrix_publications AS q ON q.sequence=o.sequence
        WHERE q.human_id=p.human_id AND q.entry_session=p.entry_session AND q.not_after_ms=p.not_after_ms
        AND json_extract(q.request,'$.binding_sha256')=json_extract(p.request,'$.binding_sha256'))
        ORDER BY sequence LIMIT ?4";
    // Constant-size deadline fence replaces per-message tombstones. Keep it in
    // the same caller transaction as deletion, including on clock regression.
    let before = at.saturating_sub(RETAIN_MS);
    conn.execute(&format!("INSERT INTO conversation_matrix_publication_retention(human_id,entry_session,retired_deadline_ms,completion_floor_ms)
        SELECT ?1,?2,COALESCE(max(not_after_ms),0),0 FROM (SELECT not_after_ms {ELIGIBLE}) WHERE true
        ON CONFLICT(human_id,entry_session) DO UPDATE SET retired_deadline_ms=max(retired_deadline_ms,excluded.retired_deadline_ms)"),
        params![human,session,before,RETIRE_BATCH])?;
    Ok(conn.execute(
        &format!("DELETE FROM conversation_matrix_publications WHERE sequence IN (SELECT sequence {ELIGIBLE})"),
        params![human, session, before, RETIRE_BATCH],
    )?)
}

/// Retires at most [`RETIRE_BATCH`] eligible confirmed copies of the
/// conversation, in the caller's transaction (owner maintenance).
pub fn retire(tx: &Transaction, human: i64, session: i64, at: Option<i64>) -> Result<Value> {
    let n = retire_on(tx, human, session, at.unwrap_or_else(now_ms))?;
    Ok(
        json!({"retired":n,"batch_limit":RETIRE_BATCH,"retention_ms":RETAIN_MS,"pending":"preserved"}),
    )
}

/// The signed receipt of a retained publication, revalidated against the
/// selected resource and the custody that signed it.
pub fn receipt(
    conn: &Connection,
    human: i64,
    session: i64,
    cfg: &PublicationConfig,
    id: &str,
) -> Result<Value> {
    anyhow::ensure!(canonical_uuid(id), "Canonical publication UUID required");
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT request,receipt,receipt_key FROM conversation_matrix_publications
         WHERE publication_id=?1 AND human_id=?2 AND entry_session=?3",
            params![id, human, session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (raw, body, public) = row.context("Committed publication unavailable")?;
    let request: PublicationRequest = serde_json::from_str(&raw)?;
    request.validate(cfg)?;
    let key = cfg.signer()?;
    anyhow::ensure!(
        URL_SAFE_NO_PAD.encode(key.public_key().as_ref()) == public,
        "Retained publication signer changed; preserve its original custody"
    );
    Ok(signed(&serde_json::from_str(&body)?, &key))
}

/// Trusted host only, after native journal confirmation has itself
/// committed: acknowledges visibility proof retention, never recipient
/// delivery. Repeating it changes nothing.
pub fn confirm(
    conn: &Connection,
    human: i64,
    session: i64,
    cfg: &PublicationConfig,
    id: &str,
    sha: &str,
) -> Result<Value> {
    anyhow::ensure!(
        canonical_uuid(id) && hash(sha),
        "Exact publication identity/hash required"
    );
    // Revalidate the selected owner/resource/key against its retained proof.
    let proof = receipt(conn, human, session, cfg, id)?;
    anyhow::ensure!(
        proof["request_sha256"] == sha,
        "Publication acknowledgment differs"
    );
    let n = conn.execute(
        "UPDATE conversation_matrix_publications
        SET confirmed_at_ms=COALESCE(confirmed_at_ms,?1)
        WHERE publication_id=?2 AND human_id=?3 AND entry_session=?4 AND request_sha256=?5",
        params![now_ms(), id, human, session, sha],
    )?;
    anyhow::ensure!(n == 1, "Publication acknowledgment lost its exact record");
    Ok(
        json!({"publication_id":id,"publication_acknowledged":true,"receiving_delivery":"not-established"}),
    )
}

/// The readable record of one retained publication (`matrix-publication:ID`),
/// `current` when its binding is the conversation's `binding` now.
pub fn source(
    conn: &Connection,
    human: i64,
    session: i64,
    binding: &str,
    id: &str,
) -> Result<Option<Value>> {
    anyhow::ensure!(canonical_uuid(id), "Canonical publication UUID required");
    let row:Option<(String,String,String,i64)>=conn.query_row("SELECT request,request_sha256,binding,committed_at_ms
        FROM conversation_matrix_publications WHERE publication_id=?1 AND human_id=?2 AND entry_session=?3",
        params![id,human,session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((raw, sha, own_binding, at)) = row else {
        return Ok(None);
    };
    let r: PublicationRequest = serde_json::from_str(&raw)?;
    let current = own_binding == binding;
    Ok(Some(
        json!({"id":format!("matrix-publication:{id}"),"kind":"matrix_visibility",
        "text":r.text,"label":"Communication record","current":current,"native_binding_current":current,"completed":Value::Null,
        "publication_id":id,"publication_resource":r.surface_ref,"publication_request_sha256":sha,
        "part_index":r.part_index,"part_count":r.part_count,"observed_at_ms":at,
        "observed_at":rfc3339(at),
        "verification":"Committed owner-local visibility publication; neither human speech, model execution authority nor receiving delivery proof."}),
    ))
}

/// A page of the conversation's retained publications after `after`, each
/// read through `source` (the caller's presentation of one record), with a
/// 512-character preview instead of the text.
pub fn page(
    conn: &Connection,
    human: i64,
    session: i64,
    after: i64,
    source: impl Fn(&str) -> Result<Option<Value>>,
) -> Result<Value> {
    anyhow::ensure!(after >= 0, "Nonnegative publication cursor required");
    let mut q = conn.prepare(
        "SELECT rowid,publication_id FROM conversation_matrix_publications
        WHERE human_id=?1 AND entry_session=?2 AND rowid>?3 ORDER BY rowid LIMIT 9",
    )?;
    let rows = q
        .query_map(params![human, session, after], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut items = Vec::new();
    for (sequence, id) in rows.iter().take(8) {
        if let Some(mut found) = source(&format!("matrix-publication:{id}"))? {
            let text = found["text"].as_str().unwrap_or("");
            let preview: String = text.chars().take(512).collect();
            if let Some(map) = found.as_object_mut() {
                map.remove("text");
            }
            found["preview"] = json!(preview);
            found["sequence"] = json!(sequence);
            items.push(found);
        }
    }
    Ok(
        json!({"schema":"dm.visibility.publication-page/v1","items":items,
        "next_after":rows.iter().take(8).next_back().map_or(after, |v| v.0),"more":rows.len()>8}),
    )
}

/// RFC 3339 of a time in ms, as chrono's `to_rfc3339` writes it (UTC,
/// `+00:00`, the fraction only when there is one).
fn rfc3339(ms: i64) -> Option<String> {
    if !(0..(1i64 << 52)).contains(&ms) {
        return None;
    }
    let (secs, milli) = (ms.div_euclid(1_000), ms.rem_euclid(1_000));
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let fraction = if milli == 0 {
        String::new()
    } else {
        format!(".{milli:03}")
    };
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}+00:00",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    ))
}

/// The commands of the owner socket (`matrix publication ...`, the Gateway
/// control socket's vocabulary that the Matrix transport speaks).
#[derive(Debug, Clone)]
pub enum Command {
    /// `status`: the public descriptor.
    Status,
    /// `completion-status`: the completion capability.
    CompletionStatus,
    /// `retire`.
    Retire,
    /// `confirm UUID SHA256`.
    Confirm {
        /// Publication.
        id: String,
        /// Request digest.
        sha: String,
    },
    /// `complete JSON`.
    Complete(Box<PublicationCompletion>),
    /// `commit JSON`.
    Commit(Box<PublicationRequest>),
    /// `inspect UUID`.
    Inspect(String),
    /// `list CURSOR`.
    List(i64),
}

impl Command {
    /// Parses what follows `publication `.
    pub fn parse(selected: &str) -> Result<Self> {
        if selected == "status" {
            return Ok(Self::Status);
        }
        if selected == "completion-status" {
            return Ok(Self::CompletionStatus);
        }
        if selected == "retire" {
            return Ok(Self::Retire);
        }
        if let Some(rest) = selected.strip_prefix("confirm ") {
            let fields: Vec<_> = rest.split_whitespace().collect();
            anyhow::ensure!(fields.len() == 2, "Expected confirm UUID REQUEST_SHA256");
            return Ok(Self::Confirm {
                id: fields[0].to_owned(),
                sha: fields[1].to_owned(),
            });
        }
        if let Some(raw) = selected.strip_prefix("complete ") {
            anyhow::ensure!(raw.len() <= 65536, "Publication completion exceeds bound");
            return Ok(Self::Complete(Box::new(serde_json::from_str(raw)?)));
        }
        if let Some(raw) = selected.strip_prefix("commit ") {
            anyhow::ensure!(raw.len() <= 65536, "Publication request exceeds bound");
            return Ok(Self::Commit(Box::new(serde_json::from_str(raw)?)));
        }
        if let Some(id) = selected.strip_prefix("inspect ") {
            return Ok(Self::Inspect(id.to_owned()));
        }
        if let Some(after) = selected.strip_prefix("list ") {
            return Ok(Self::List(after.parse()?));
        }
        bail!(
            "Expected publication status, completion-status, commit JSON, complete JSON, inspect UUID, confirm UUID HASH, retire or list CURSOR"
        )
    }
}

/// The completion capability (`completion-status`), separate from the
/// closed signed publication descriptor.
pub fn completion_capability() -> Value {
    json!({"schema":"dm.visibility.publication-completion-capability/v1",
    "max_window_ms":60000,"requires":"pinned-unacknowledged-multipart"})
}

#[cfg(test)]
mod tests;
