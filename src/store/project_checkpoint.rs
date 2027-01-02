//! Durable shadow project links. Original source and effect owners remain authoritative.
use super::*;
use serde::{Deserialize, Serialize};

mod recovery;
pub(super) use recovery::ancestor_session_on;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectLink {
    pub project: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<Uuid>,
    pub locator: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectEvidence {
    pub repository: Uuid,
    pub commit: String,
}

impl ProjectLink {
    fn repository_id(&self) -> Uuid {
        self.repository.unwrap_or(self.project)
    }

    fn public_revision(&self) -> serde_json::Value {
        let label = self.label.clone().unwrap_or_else(|| {
            let locator = self.locator.strip_prefix("git:").unwrap_or_default();
            if locator.starts_with("local:") {
                return "Repositorio local".into();
            }
            locator
                .trim_end_matches('/')
                .rsplit(['/', ':'])
                .next()
                .unwrap_or_default()
                .trim_end_matches(".git")
                .trim()
                .chars()
                .take(80)
                .collect()
        });
        serde_json::json!({
            "project":self.project,"repository":self.repository_id(),
            "label":if label.is_empty() {"Repositorio"} else {label.as_str()},
            "commit":self.commit,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CheckpointSource {
    Observer {
        native: String,
        revision: i64,
        source_revision: String,
    },
    Conversation {
        source: String,
        revision: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProjectWorkKind {
    Decision,
    Dependency,
    NextAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectWorkItem {
    kind: ProjectWorkKind,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectWorkCitation {
    link: ProjectLink,
    work: Vec<ProjectWorkItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectDelta {
    pub operation: Uuid,
    pub expected_revision: i64,
    pub workspace: String,
    pub link: ProjectLink,
    pub sources: Vec<CheckpointSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work: Option<Vec<ProjectWorkItem>>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProjectCheckpoint {
    pub revision: i64,
    pub author: i64,
    pub local_turn: i64,
    pub delta: ProjectDelta,
}

fn exact_git_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn workspace_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    claim: &str,
) -> Result<(i64, PathBuf)> {
    conn.query_row(
        "SELECT s.id,s.topic_folder FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
           AND s.topic_folder_owner=?3 AND s.topic_folder_claim=?4 AND s.topic_folder IS NOT NULL",
        params![key.chat_id, key.thread_id, human, claim],
        |row| Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?))),
    )
    .optional()?
    .context("Current owned topic workspace unavailable")
}

fn check_sources(
    conn: &Connection,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
    sources: &[CheckpointSource],
    link: &ProjectLink,
    work: Option<&[ProjectWorkItem]>,
) -> Result<()> {
    let mut supported = false;
    for source in sources {
        let matches_link = match source {
            CheckpointSource::Observer {
                native,
                revision,
                source_revision,
            } => {
                let session = match ancestor_session_on(conn, key, human, native)? {
                    Some(session) => session,
                    None => observer_cards::binding(conn, key, human, native)?,
                };
                let (card, evidence): (String, String) = conn
                    .query_row(
                        "SELECT c.doc,a.source_doc FROM interaction_observer_cards c
                     JOIN interaction_observer_attempts a ON a.id=c.attempt_id
                     JOIN sessions s ON s.id=c.session_id
                     WHERE c.session_id=?1 AND c.native_thread=?2 AND c.revision=?3
                       AND a.human_id=?4 AND a.source_revision=?5 AND s.force_fresh_thread=0",
                        params![session, native, revision, human, source_revision],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .context("Observer evidence unavailable at the selected revision")?;
                let card: observer_cards::ObserverCard = serde_json::from_str(&card)?;
                let evidence: serde_json::Value = serde_json::from_str(&evidence)?;
                let entries = ["entries", "in_progress_entries"]
                    .into_iter()
                    .flat_map(|field| evidence[field].as_array().into_iter().flatten())
                    .collect::<Vec<_>>();
                card.supports.iter().any(|index| {
                    entries
                        .get(*index)
                        .and_then(|value| value.as_str())
                        .is_some_and(|text| cites_project(text, link, work))
                })
            }
            CheckpointSource::Conversation { source, revision } => {
                let evidence = presentation::project_source_on(conn, human, entry, source, key)?
                    .filter(|view| {
                        (key == entry || view["target"] == serde_json::json!(key))
                            && view["revision"].as_str() == Some(revision)
                            && view["current"].as_bool() != Some(false)
                            && view["native_binding_current"].as_bool() != Some(false)
                    })
                    .context("Conversation evidence unavailable at the selected revision")?;
                evidence["text"]
                    .as_str()
                    .is_some_and(|text| cites_project(text, link, work))
            }
        };
        supported |= matches_link;
    }
    anyhow::ensure!(
        supported,
        "No retained source cites the exact project checkpoint"
    );
    Ok(())
}

fn cites_project(text: &str, link: &ProjectLink, work: Option<&[ProjectWorkItem]>) -> bool {
    text.lines().map(str::trim).any(|line| match work {
        Some(work) => line
            .strip_prefix("Project checkpoint: ")
            .and_then(|raw| serde_json::from_str::<ProjectWorkCitation>(raw).ok())
            .is_some_and(|cited| cited.link == *link && cited.work == work),
        None => line
            .strip_prefix("Project link: ")
            .and_then(|raw| serde_json::from_str::<ProjectLink>(raw).ok())
            .is_some_and(|cited| cited == *link),
    })
}

fn stable_git_origin(origin: &str) -> bool {
    if Path::new(origin).is_absolute() {
        return true;
    }
    if origin.contains("://") {
        return reqwest::Url::parse(origin).is_ok_and(|url| {
            matches!(url.scheme(), "file" | "git" | "ssh" | "http" | "https")
                && url.password().is_none()
                && (!matches!(url.scheme(), "http" | "https") || url.username().is_empty())
                && url.query().is_none()
                && url.fragment().is_none()
        });
    }
    // In Git's scp-like spelling only a colon before any slash selects a host.
    origin.split_once(':').is_some_and(|(host, repository)| {
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b))
            && !repository.is_empty()
            && !repository.starts_with(':')
    })
}

fn verify_checkout(folder: &Path, claim: &str, checkout: &Path, link: &ProjectLink) -> Result<()> {
    anyhow::ensure!(
        crate::files::workspace_marker_matches(folder, claim)?,
        "Topic workspace ownership marker unavailable"
    );
    let commit = &link.commit;
    anyhow::ensure!(
        checkout.components().all(|part| matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )),
        "Select a checkout relative to the topic workspace"
    );
    let folder = folder
        .canonicalize()
        .context("Topic workspace unavailable")?;
    let checkout = folder
        .join(checkout)
        .canonicalize()
        .context("Selected checkout unavailable")?;
    anyhow::ensure!(
        checkout.starts_with(&folder),
        "Selected checkout is outside the topic workspace"
    );

    let inspect = |args: &[&str]| -> Result<Vec<u8>> {
        let output = std::process::Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_CEILING_DIRECTORIES", &folder)
            .current_dir(&checkout)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .context("Git inspection unavailable")?;
        anyhow::ensure!(output.status.success(), "Selected Git revision unavailable");
        Ok(output.stdout)
    };
    anyhow::ensure!(
        inspect(&["rev-parse", "--show-prefix"])? == b"\n"
            && inspect(&["rev-parse", "--show-object-format"])?
                == if commit.len() == 40 {
                    b"sha1\n".as_slice()
                } else {
                    b"sha256\n".as_slice()
                }
            && inspect(&["cat-file", "-t", commit])? == b"commit\n",
        "Select an exact commit at the checkout root"
    );
    let locator = link
        .locator
        .strip_prefix("git:")
        .context("Missing Git locator")?;
    let (key, expected) = if let Some(local) = locator.strip_prefix("local:") {
        anyhow::ensure!(
            Uuid::parse_str(local).ok() == Some(link.repository_id()),
            "Local repository identity differs"
        );
        ("daimon.project-id", local)
    } else {
        anyhow::ensure!(
            stable_git_origin(locator),
            "Git origin must be stable across checkout moves"
        );
        ("remote.origin.url", locator)
    };
    let actual = inspect(&["config", "--local", "--get-all", key])?;
    anyhow::ensure!(
        actual.strip_suffix(b"\n") == Some(expected.as_bytes()),
        "Checkout does not match the selected Git locator"
    );
    anyhow::ensure!(
        crate::files::workspace_marker_matches(&folder, claim)?,
        "Topic workspace changed during Git inspection"
    );
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct LinkSelector<'a> {
    project: Option<Uuid>,
    repository: Option<Uuid>,
    commit: Option<&'a str>,
}

fn checkpoint_on(
    conn: &Connection,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
    session: i64,
    workspace: &str,
    selector: LinkSelector<'_>,
) -> Result<Option<ProjectCheckpoint>> {
    let raw: Option<String> = conn.query_row(
        "SELECT doc FROM project_checkpoint_deltas WHERE session_id=?1
         AND (?2 IS NULL OR json_extract(doc,'$.delta.link.project')=?2)
         AND (?3 IS NULL OR COALESCE(json_extract(doc,'$.delta.link.repository'),json_extract(doc,'$.delta.link.project'))=?3)
         AND (?4 IS NULL OR json_extract(doc,'$.delta.link.commit')=?4)
         ORDER BY revision DESC LIMIT 1",
        params![session, selector.project.map(|project| project.to_string()), selector.repository.map(|id|id.to_string()), selector.commit], |row| row.get(0),
    ).optional()?;
    let checkpoint = raw
        .map(|raw| serde_json::from_str::<ProjectCheckpoint>(&raw))
        .transpose()?;
    if let Some(checkpoint) = &checkpoint {
        anyhow::ensure!(
            checkpoint.author == human && checkpoint.delta.workspace == workspace,
            "Checkpoint belongs to a prior topic binding"
        );
        check_sources(
            conn,
            key,
            entry,
            human,
            &checkpoint.delta.sources,
            &checkpoint.delta.link,
            checkpoint.delta.work.as_deref(),
        )?;
    }
    Ok(checkpoint)
}

fn catalog_revision_on(conn: &Connection, session: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(revision),0) FROM project_checkpoint_deltas WHERE session_id=?1",
        [session],
        |row| row.get(0),
    )?)
}

fn catalog_on(
    conn: &Connection,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
    session: i64,
    workspace: &str,
    page: (Option<i64>, Option<Uuid>),
) -> Result<(Vec<ProjectCheckpoint>, Option<i64>)> {
    let mut query = conn.prepare(
        "SELECT project,repository,tip FROM (
             SELECT json_extract(doc,'$.delta.link.project') AS project,
                    COALESCE(json_extract(doc,'$.delta.link.repository'),json_extract(doc,'$.delta.link.project')) AS repository,
                    MAX(revision) AS tip
             FROM project_checkpoint_deltas WHERE session_id=?1 AND json_extract(doc,'$.delta.workspace')=?2
             AND (?4 IS NULL OR json_extract(doc,'$.delta.link.project')=?4)
             GROUP BY project,repository)
         WHERE (?3 IS NULL OR tip<?3) ORDER BY tip DESC LIMIT 9",
    )?;
    let mut rows = query.query(params![
        session,
        workspace,
        page.0,
        page.1.map(|id| id.to_string())
    ])?;
    let mut links = Vec::new();
    let mut last = None;
    for _ in 0..8 {
        let Some(row) = rows.next()? else {
            break;
        };
        last = Some(row.get::<_, i64>(2)?);
        let selector = LinkSelector {
            project: Some(Uuid::parse_str(&row.get::<_, String>(0)?)?),
            repository: Some(Uuid::parse_str(&row.get::<_, String>(1)?)?),
            commit: None,
        };
        if let Ok(Some(checkpoint)) =
            checkpoint_on(conn, key, entry, human, session, workspace, selector)
        {
            links.push(checkpoint);
        }
    }
    let next = if rows.next()?.is_some() { last } else { None };
    Ok((links, next))
}

impl Store {
    pub(super) fn init_project_checkpoints(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS project_checkpoint_deltas(
                session_id INTEGER NOT NULL,
                revision INTEGER NOT NULL,
                operation TEXT NOT NULL,
                doc TEXT NOT NULL,
                PRIMARY KEY(session_id,revision),
                UNIQUE(session_id,operation));
                CREATE TABLE IF NOT EXISTS project_checkpoint_recovery(
                session_id INTEGER PRIMARY KEY,
                doc TEXT NOT NULL);",
            )?;
        Ok(())
    }

    pub(crate) fn topic_project_projection(
        &self,
        human: i64,
        entry: SessionKey,
        key: SessionKey,
        cursor: Option<&str>,
        selected: Option<(Uuid, Uuid)>,
        evidence: &[ProjectEvidence],
    ) -> Result<serde_json::Value> {
        anyhow::ensure!(
            evidence.is_empty()
                || (selected.is_some()
                    && cursor.is_none()
                    && evidence.len() <= 8
                    && evidence
                        .iter()
                        .all(|row| !row.repository.is_nil() && exact_git_commit(&row.commit))),
            "Select bounded exact project evidence"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (entry_session, native) = presentation::entry_on(&conn, human, entry)?;
        let (session, folder, claim): (i64, Option<String>, Option<String>) = conn.query_row(
            "SELECT s.id,s.topic_folder,s.topic_folder_claim FROM sessions s
             JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
               AND (s.topic_folder IS NULL OR s.topic_folder_owner=?3)",
            params![key.chat_id, key.thread_id, human],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let revision = catalog_revision_on(&conn, session)?;
        let page = cursor
            .map(|value| -> Result<(i64, i64)> {
                let (revision, before) = value.split_once('.').context("Invalid project cursor")?;
                let (revision, before) = (revision.parse::<i64>()?, before.parse::<i64>()?);
                anyhow::ensure!(before > 0 && before <= revision, "Invalid project cursor");
                Ok((revision, before))
            })
            .transpose()?;
        let restarted = page.is_some_and(|(previous, _)| previous != revision);
        let before = page.filter(|_| !restarted).map(|(_, before)| before);
        let (links, next) = match (folder.as_deref(), claim.as_deref()) {
            (None, None) if selected.is_none() => (Vec::new(), None),
            (Some(folder), Some(claim)) => {
                anyhow::ensure!(
                    crate::files::workspace_marker_matches(Path::new(folder), claim)?,
                    "Topic workspace ownership marker unavailable"
                );
                if let Some((project, repository)) = selected {
                    anyhow::ensure!(
                        checkpoint_on(
                            &conn,
                            key,
                            entry,
                            human,
                            session,
                            claim,
                            LinkSelector {
                                project: Some(project),
                                repository: Some(repository),
                                commit: None,
                            }
                        )?
                        .is_some(),
                        "Current project selection unavailable"
                    );
                }
                catalog_on(
                    &conn,
                    key,
                    entry,
                    human,
                    session,
                    claim,
                    (before, selected.map(|pair| pair.0)),
                )?
            }
            _ => anyhow::bail!("Current owned topic workspace unavailable"),
        };
        let next = next.map(|before| format!("{revision}.{before}"));
        let repositories = links
            .iter()
            .map(|checkpoint| checkpoint.delta.link.public_revision())
            .collect::<Vec<_>>();
        let mut historical = Vec::new();
        if let (Some((project, _)), Some(claim)) = (selected, claim.as_deref()) {
            for row in evidence {
                let selector = LinkSelector {
                    project: Some(project),
                    repository: Some(row.repository),
                    commit: None,
                };
                let Ok(Some(tip)) =
                    checkpoint_on(&conn, key, entry, human, session, claim, selector)
                else {
                    continue;
                };
                let Ok(Some(old)) = checkpoint_on(
                    &conn,
                    key,
                    entry,
                    human,
                    session,
                    claim,
                    LinkSelector {
                        commit: Some(&row.commit),
                        ..selector
                    },
                ) else {
                    continue;
                };
                if old.delta.link.locator == tip.delta.link.locator {
                    let mut link = tip.delta.link;
                    link.commit = old.delta.link.commit;
                    historical.push(link.public_revision());
                }
            }
        }
        Ok(serde_json::json!({
            "schema":"daimon.topic-projects/v1",
            "entry_binding":[human,entry,entry_session,native],
            "target":key,"repositories":repositories,"next":next,"restarted":restarted,
            "project":selected.map(|pair| pair.0),"evidence":historical,
        }))
    }
}

/// Test-only entry for the continuity restore check (core-spec §2, review B5):
/// one project checkpoint written and recovered through the engine's own
/// checkpoint path, so the check does not read what the exporter wrote.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_conversation_source_requires_current_audience_and_exact_revision() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(db.path(), &[100], &defaults).unwrap();
        let entry = SessionKey::new(100, Some(8));
        let worker = SessionKey::new(100, Some(9));
        let session = store.ensure_session(entry, 100, &defaults).unwrap();
        store.ensure_session(worker, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Pick a project".into(),
                    review_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(local, "entry-native")
            .unwrap();
        let link = ProjectLink {
            project: Uuid::now_v7(),
            repository: None,
            locator: "git:/fixture/story.git".into(),
            commit: "1".repeat(40),
            label: None,
        };
        let answer = format!(
            "The selected story.\nProject link: {}",
            serde_json::to_string(&link).unwrap()
        );
        store
            .record_native_message(
                local,
                "entry-native",
                "entry-turn",
                "answer",
                Some("final_answer"),
                &answer,
            )
            .unwrap();

        let page = store
            .interaction_presentation_list(100, entry, 0, 0)
            .unwrap();
        let item = &page["items"][0];
        let sources = [CheckpointSource::Conversation {
            source: item["id"].as_str().unwrap().into(),
            revision: item["revision"].as_str().unwrap().into(),
        }];
        {
            let conn = store.conn.lock().unwrap();
            assert!(check_sources(&conn, entry, entry, 100, &sources, &link, None).is_ok());
            assert!(check_sources(&conn, worker, entry, 100, &sources, &link, None).is_err());
        }
        store
            .set_session_codex_thread(entry, "replacement")
            .unwrap();
        let conn = store.conn.lock().unwrap();
        assert!(check_sources(&conn, entry, entry, 100, &sources, &link, None).is_err());
    }
}
