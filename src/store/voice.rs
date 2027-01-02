//! Immutable derived voice content alongside, never inside, original ingress JSON.
use super::*;
use crate::voice::TranscriptSource;
use anyhow::bail;

pub(super) fn portable_generation_matches_on(
    conn: &Connection,
    update: i64,
    target: SessionKey,
    human: i64,
) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_voice_inputs v
         JOIN sessions s ON s.id=v.session_id
         JOIN conversation_entry_generations g ON g.session_id=s.id
         WHERE v.update_id=?1 AND v.human_id=?2 AND s.creator_user_id=?2
           AND s.chat_id=?3 AND s.thread_id=?4 AND v.portable_generation=g.generation
           AND v.phase='committed')",
        params![update, human, target.chat_id, target.thread_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

pub(super) fn content_on(
    conn: &Connection,
    update: &crate::telegram::Update,
    human: i64,
) -> Result<(String, Option<TranscriptSource>)> {
    let m = update
        .message
        .as_ref()
        .context("Missing original message")?;
    if m.from.as_ref().is_none_or(|u| u.id != human || u.is_bot) {
        bail!("Original author mismatch");
    }
    if let Some(text) = &m.text {
        return Ok((text.clone(), None));
    }
    let voice = m.voice.as_ref().context("No committed text or voice")?;
    let (text,raw):(String,String)=conn.query_row("SELECT v.text,v.source FROM interaction_voice_inputs v JOIN incoming_updates i ON i.update_id=v.update_id JOIN sessions binding ON binding.id=v.session_id AND binding.creator_user_id=v.human_id AND binding.codex_thread_id IS v.native JOIN users u ON u.tg_user_id=v.human_id JOIN bot_state epoch ON epoch.key='stop_input_epoch:'||i.update_id LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||v.human_id WHERE v.update_id=?1 AND v.human_id=?2 AND v.phase='committed' AND u.allowed=1 AND epoch.value=COALESCE(current.value,'initial')",params![update.update_id,human],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let source: TranscriptSource = serde_json::from_str(&raw)?;
    if source.telegram_file_id.as_deref() != Some(voice.file_id.as_str()) {
        bail!("Original voice changed");
    }
    Ok((text, Some(source)))
}

impl Store {
    pub(super) fn init_voice(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_voice_inputs(update_id INTEGER PRIMARY KEY REFERENCES incoming_updates(update_id),human_id INTEGER NOT NULL,session_id INTEGER NOT NULL,native TEXT,phase TEXT NOT NULL,text TEXT,source TEXT,instance_id TEXT NOT NULL);")?;
        let has_portable: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('interaction_voice_inputs')
             WHERE name='portable_generation')",
            [],
            |row| row.get(0),
        )?;
        if !has_portable {
            conn.execute(
                "ALTER TABLE interaction_voice_inputs ADD COLUMN portable_generation TEXT",
                [],
            )?;
        }
        let continuity = super::conversation_entry::CODEX_PROJECT_CONTINUATION;
        conn.execute_batch(&format!("BEGIN IMMEDIATE; DROP TRIGGER IF EXISTS voice_binding_retired;
            CREATE TRIGGER voice_binding_retired AFTER UPDATE OF codex_thread_id,force_fresh_thread,creator_user_id ON sessions
            WHEN NOT ({continuity}) BEGIN
            UPDATE interaction_voice_inputs SET phase='retired' WHERE session_id=NEW.id AND phase IN ('preparing','committed') AND (native IS NOT NEW.codex_thread_id OR NEW.force_fresh_thread=1 OR human_id!=NEW.creator_user_id);
            END;
            CREATE TRIGGER IF NOT EXISTS voice_owner_revoked AFTER UPDATE OF allowed ON users WHEN NEW.allowed=0 BEGIN
            UPDATE interaction_voice_inputs SET phase='retired' WHERE human_id=NEW.tg_user_id AND phase IN ('preparing','committed');
            END; COMMIT;"))?;
        conn.execute("UPDATE interaction_voice_inputs SET phase='uncertain' WHERE phase='preparing' AND instance_id!=?1",[&self.instance_id])?;
        Ok(())
    }
}
