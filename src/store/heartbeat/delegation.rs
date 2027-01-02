//! Causal attention ownership travels with the existing immutable workflow.
//! Each fresh worker reserves from the original account, never a copied balance.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::store) struct AttentionOwner {
    pub entry: SessionKey,
    pub native: String,
    pub generation: u64,
    #[serde(default)]
    pub activation: Option<lanes::Activation>,
}

pub(in crate::store) fn owner_current_on(
    conn: &Connection,
    human: i64,
    owner: &AttentionOwner,
) -> Result<()> {
    let activation = owner
        .activation
        .as_ref()
        .context("Attention lane attribution missing")?;
    anyhow::ensure!(
        lanes::current_on(conn, human, owner.entry, activation)?,
        "Attention lane is paused or stale"
    );
    let (_, native) = super::super::presentation::entry_on(conn, human, owner.entry)?;
    anyhow::ensure!(
        native == owner.native
            && generation_current_on(conn, human, owner.entry, owner.generation)?,
        "Attention owner is paused, stale or rebound"
    );
    Ok(())
}

pub(in crate::store) fn owner_for_turn_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    native: &str,
    physical: &str,
) -> Result<Option<AttentionOwner>> {
    let (session, bound) = super::super::presentation::entry_on(conn, human, entry)?;
    anyhow::ensure!(bound == native, "Attention caller binding changed");
    let mut q = conn.prepare("SELECT b.value FROM bot_state b JOIN turns t ON b.key='heartbeat_execution:'||t.id WHERE t.session_id=?1 AND t.from_user_id=?2 AND json_extract(b.value,'$.native')=?3 AND json_extract(b.value,'$.physical')=?4 LIMIT 2")?;
    let rows = q
        .query_map(params![session, human, native, physical], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(None);
    }
    anyhow::ensure!(rows.len() == 1, "Ambiguous attention execution");
    let record: Value = serde_json::from_str(&rows[0])?;
    anyhow::ensure!(
        record["phase"] == "owned",
        "Attention execution no longer owns delegated admission"
    );
    let owner = match record.get("owner") {
        Some(value) => serde_json::from_value(value.clone())?,
        None => AttentionOwner {
            activation: Some(serde_json::from_value(record["activation"].clone())?),
            entry,
            native: native.into(),
            generation: record["generation"]
                .as_u64()
                .context("Missing attention generation")?,
        },
    };
    owner_current_on(conn, human, &owner)?;
    Ok(Some(owner))
}
