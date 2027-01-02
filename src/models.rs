use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::SearchMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    pub chat_id: i64,
    pub thread_id: i64,
}

impl SessionKey {
    pub fn new(chat_id: i64, thread_id: Option<i64>) -> Self {
        Self {
            chat_id,
            thread_id: thread_id.unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserRole {
    Admin,
    User,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }
}

impl TryFrom<&str> for UserRole {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "admin" => Ok(Self::Admin),
            "user" => Ok(Self::User),
            other => anyhow::bail!("unsupported role {other}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub tg_user_id: i64,
    pub allowed: bool,
}

#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: i64,
    pub key: SessionKey,
    pub session_title: Option<String>,
    pub codex_thread_id: Option<String>,
    pub force_fresh_thread: bool,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub session_prompt: Option<String>,
    pub sandbox_mode: String,
    pub approval_policy: String,
    pub search_mode: SearchMode,
    pub busy: bool,
}

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub session_key: SessionKey,
    pub from_user_id: i64,
    pub prompt: String,
    pub review_mode: Option<ReviewRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub base: Option<String>,
    pub commit: Option<String>,
    pub uncommitted: bool,
    pub title: Option<String>,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LocalAttachment {
    pub path: PathBuf,
    pub file_name: String,
}
