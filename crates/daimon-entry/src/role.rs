//! The conversation's role in the daimon (#1785), configured per entry.
//!
//! An entry may serve the daimon's general (integrating) conversation. The
//! role gives that conversation the general's duties as text, with the
//! owner's standing identity, at every native start: the packaged template
//! (`adapters/roles/general.md`) or the owner's own file. The Gateway's
//! duties themselves are tools: the `gateway` server of the owner's MCP list
//! (custody `gateway_controller`), which the Gateway serves only for its
//! configured general while the new core owns it.

use std::path::PathBuf;

use serde::Deserialize;

use crate::Config;

/// The packaged duties of the general role.
pub(crate) const GENERAL: &str = include_str!("../../../adapters/roles/general.md");

/// What every conversation does with the work it hands over and owes, given
/// after the standing identity whatever its role.
pub(crate) const COMMON: &str = include_str!("../../../adapters/roles/topic.md");

/// The roles an entry can serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Name {
    /// The daimon's general (integrating) conversation.
    General,
}

/// The role of the conversation this entry serves.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Role {
    /// Which role.
    pub name: Name,
    /// The owner's own duties text instead of the packaged one (a regular
    /// file only its owner can write, at most 16 KiB, as the standing
    /// identity).
    #[serde(default)]
    pub duties: Option<PathBuf>,
}

impl Role {
    /// The duties text. An owner's file that is not valid is an error.
    pub fn duties(&self) -> Result<String, String> {
        match (&self.duties, self.name) {
            (Some(file), _) => crate::identity::owned_file(file)
                .map_err(|e| format!("the role's duties file is not valid: {e}")),
            (None, Name::General) => Ok(GENERAL.to_owned()),
        }
    }

    /// What `/v1/health` says of it.
    pub fn health(&self) -> serde_json::Value {
        serde_json::json!({
            "name": match self.name { Name::General => "general" },
            "duties": match self.duties() {
                Ok(_) if self.duties.is_some() => "owner file".to_owned(),
                Ok(_) => "packaged".to_owned(),
                Err(e) => e,
            },
        })
    }
}

/// The text a session is given: the standing identity, the body's
/// orientation (body.rs), what every conversation does with its commissions,
/// then the role's duties. None when there is no identity and no role: the
/// common text never stands in for an identity. A duties file that turned invalid after the start is replaced by the
/// packaged duties of its role, and said.
pub(crate) fn compose(config: &Config, identity: Option<String>) -> Option<String> {
    let identity = crate::body::oriented(config, identity);
    let duties = config.role.as_ref().map(|role| {
        role.duties().unwrap_or_else(|e| {
            eprintln!("daimon-entry: {e}; the packaged duties are served");
            match role.name {
                Name::General => GENERAL.to_owned(),
            }
        })
    });
    join(identity, duties)
}

fn join(identity: Option<String>, duties: Option<String>) -> Option<String> {
    if identity.is_none() && duties.is_none() {
        return None;
    }
    let all = [identity, Some(COMMON.trim_end().to_owned()), duties];
    Some(all.into_iter().flatten().collect::<Vec<_>>().join("\n\n"))
}

#[cfg(test)]
#[path = "../tests/unit/role.rs"]
mod tests;
