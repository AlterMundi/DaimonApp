//! Matrix destinations are the being's live signed tribe membership.
//!
//! The configured owner host reads the adopted steward-signed admissions and
//! removals of this host's tribe (`--members`) at send time. Each member's
//! steward-signed home mailbox address (`being@host`) is its selectable label.
//! Nothing here keeps a configured or stale copy for selection: a send always
//! resolves live, and capabilities use at most a few seconds of the last live
//! answer. Labels of already-retained messages may use the last verified
//! answer, marked historical; they never select a destination.
use super::*;

/// Upper bound on one live membership answer; larger answers are refused.
/// 128 members at the longest signed address stay below the 64 KiB host
/// reply bound, which the owner host also checks on the serialized answer.
pub(super) const MAX_MEMBERS: usize = 128;
/// A cold capabilities read gives up after this long; a send uses the
/// transport's own deadline.
const CAPABILITIES_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
/// Bound on retained historical labels per transport.
const MAX_HISTORICAL_LABELS: usize = 4096;
/// Bounded reuse of a live answer for capabilities and labels, never for sends.
const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);
const SCHEMA: &str = "daimon-gateway.matrix-members/v1";
pub(super) const UNAVAILABLE: &str =
    "Live tribe membership is unavailable; no stored destination list is used";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveTarget {
    /// The local part of the signed home address, or the whole address when
    /// two members share that local part.
    pub name: String,
    pub address: String,
    pub destination: MatrixDestination,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    schema: String,
    tribe_ref: String,
    members: Vec<Member>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    being_ref: String,
    home: String,
}

type Cache = std::collections::BTreeMap<String, (std::time::Instant, Vec<LiveTarget>)>;
static CACHE: std::sync::Mutex<Cache> = std::sync::Mutex::new(Cache::new());
/// Single flight for cold capabilities reads: concurrent callers wait for one
/// host process and then reuse its answer.
static FLIGHT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type Labels = std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;
/// being_ref -> label from verified answers, for presentation of retained
/// messages only. Never consulted for selection.
static HISTORICAL: std::sync::Mutex<Labels> = std::sync::Mutex::new(Labels::new());

fn cache_key(transport: &MatrixTransportConfig) -> String {
    serde_json::to_string(&(&transport.command, &transport.source)).unwrap_or_default()
}

fn valid_address(address: &str) -> bool {
    let Some((local, host)) = address.split_once('@') else {
        return false;
    };
    let lower = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&local.len())
        && (1..=253).contains(&host.len())
        && lower(local.as_bytes()[0])
        && lower(host.as_bytes()[0])
        && local.bytes().all(|c| lower(c) || c == b'-')
        && host.bytes().all(|c| lower(c) || c == b'-' || c == b'.')
}

/// The live members other than this being, with their selectable labels.
pub(super) fn parse(own: &str, value: Value) -> Result<Vec<LiveTarget>> {
    let page: Page = serde_json::from_value(value).context(UNAVAILABLE)?;
    anyhow::ensure!(
        page.schema == SCHEMA && !page.tribe_ref.is_empty(),
        "{UNAVAILABLE}: unsupported membership answer"
    );
    anyhow::ensure!(
        page.members.len() <= MAX_MEMBERS,
        "Live tribe membership exceeds {MAX_MEMBERS} members; refusing to select from it"
    );
    let mut seen = std::collections::HashSet::new();
    let mut members = vec![];
    for member in page.members {
        let destination = MatrixDestination::Being {
            being_ref: member.being_ref,
        };
        destination.validate()?;
        anyhow::ensure!(
            valid_address(&member.home) && seen.insert(destination.being().to_owned()),
            "{UNAVAILABLE}: invalid or duplicate member"
        );
        if destination.being() != own {
            members.push((member.home, destination));
        }
    }
    let local = |address: &str| address.split_once('@').map_or("", |(l, _)| l).to_owned();
    let mut targets = members
        .iter()
        .map(|(address, destination)| {
            let name = local(address);
            let shared = members.iter().filter(|(a, _)| local(a) == name).count() > 1;
            LiveTarget {
                name: if shared { address.clone() } else { name },
                address: address.clone(),
                destination: destination.clone(),
            }
        })
        .collect::<Vec<_>>();
    targets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(targets)
}

/// The owner body as the host reads it: exactly its being and embodiment,
/// the same closed form every other host mode receives. The configured
/// `kind` tag is Gateway configuration, not part of the host selection, and
/// the host refuses a selection that carries it.
fn host_source(source: &MatrixDestination) -> Result<Value> {
    match source {
        MatrixDestination::Body {
            being_ref,
            embodiment_id,
        } => Ok(json!({"being_ref":being_ref,"embodiment_id":embodiment_id})),
        MatrixDestination::Being { .. } => {
            bail!("{UNAVAILABLE}: the configured source is not an owner body")
        }
    }
}

/// Resolve the current members now. Used for every send; refreshes the cache.
pub(super) async fn resolve(transport: &MatrixTransportConfig) -> Result<Vec<LiveTarget>> {
    let resolved = match host_source(&transport.source) {
        Ok(source) => host_command_mode(transport, &json!({"source":source}), Some("--members"))
            .await
            .map_err(|error| anyhow!("{UNAVAILABLE}: {error}"))
            .and_then(|raw| parse(transport.source.being(), raw)),
        Err(error) => Err(error),
    };
    let key = cache_key(transport);
    let mut cache = CACHE.lock().expect("Matrix members cache poisoned");
    cache.retain(|_, (at, _)| at.elapsed() <= CACHE_TTL);
    match &resolved {
        Ok(targets) => {
            cache.insert(key.clone(), (std::time::Instant::now(), targets.clone()));
            let mut historical = HISTORICAL.lock().expect("Matrix labels poisoned");
            let labels = historical.entry(key).or_default();
            if labels.len() + targets.len() > MAX_HISTORICAL_LABELS {
                labels.clear();
            }
            for target in targets {
                labels.insert(target.destination.being().to_owned(), target.name.clone());
            }
        }
        // A failed read also retires the previous answer: nothing older is shown.
        Err(_) => {
            cache.remove(&key);
        }
    }
    drop(cache);
    resolved
}

fn fresh(transport: &MatrixTransportConfig) -> Option<Vec<LiveTarget>> {
    CACHE
        .lock()
        .expect("Matrix members cache poisoned")
        .get(&cache_key(transport))
        .filter(|(at, _)| at.elapsed() <= CACHE_TTL)
        .map(|(_, targets)| targets.clone())
}

/// Capabilities listing: a live answer at most a few seconds old. Concurrent
/// cold callers share one host process.
pub(super) async fn listed(transport: &MatrixTransportConfig) -> Result<Vec<LiveTarget>> {
    if let Some(targets) = fresh(transport) {
        return Ok(targets);
    }
    let _flight = FLIGHT.lock().await;
    match fresh(transport) {
        Some(targets) => Ok(targets),
        None => resolve(transport).await,
    }
}

/// `listed`, abandoned (and its host process stopped) when the request
/// closes, the Gateway shuts down or a short deadline passes.
pub(super) async fn listed_until(
    transport: &MatrixTransportConfig,
    closed: &CancellationToken,
    shutdown: &CancellationToken,
) -> Result<Vec<LiveTarget>> {
    tokio::select! {
        biased;
        _ = closed.cancelled() => bail!("{UNAVAILABLE}: membership read closed"),
        _ = shutdown.cancelled() => bail!("{UNAVAILABLE}: membership read shutdown"),
        result = tokio::time::timeout(CAPABILITIES_DEADLINE, listed(transport)) => {
            result.map_err(|_| anyhow!("{UNAVAILABLE}: membership read deadline"))?
        }
    }
}

/// Presentation only: the label a verified answer gave this being, possibly
/// from before a later removal. Absent, the caller shows the signed being
/// reference. Never used to select a destination.
pub(crate) fn historical_name(
    transport: &MatrixTransportConfig,
    being_ref: &str,
) -> Option<String> {
    HISTORICAL
        .lock()
        .expect("Matrix labels poisoned")
        .get(&cache_key(transport))?
        .get(being_ref)
        .cloned()
}

/// One live member by its label, its signed home address or its being
/// reference. A bare label that also names a local topic is refused.
pub(super) fn select<'a>(
    targets: &'a [LiveTarget],
    selector: &str,
    local_conflict: bool,
) -> Result<&'a LiveTarget> {
    let matches = targets
        .iter()
        .filter(|t| {
            t.name.eq_ignore_ascii_case(selector)
                || t.address.eq_ignore_ascii_case(selector)
                || t.destination.being() == selector
        })
        .collect::<Vec<_>>();
    let [target] = matches[..] else {
        bail!("Select one current tribe member by label, being@host address or being reference");
    };
    if local_conflict
        && !target.address.eq_ignore_ascii_case(selector)
        && target.destination.being() != selector
    {
        bail!("The label also names a local topic; select the member by its being@host address");
    }
    Ok(target)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn being(c: char) -> String {
        format!("dm:being:v1:{}", c.to_string().repeat(43))
    }

    /// The fake owner host answers `--members` from a state file, as the
    /// real operator answers from the adopted membership store; a missing
    /// file is an unavailable source.
    fn transport(state: &std::path::Path) -> MatrixTransportConfig {
        let script = r#"
import json, sys
assert sys.argv[-1] == "--members", sys.argv
source = json.load(sys.stdin)["source"]
# The real operator closes the selection to exactly these fields.
assert set(source) == {"being_ref", "embodiment_id"}, source
with open(sys.argv[1]) as f:
    members = json.load(f)
print(json.dumps(dict(schema="daimon-gateway.matrix-members/v1", tribe_ref="tribe:fixture", members=members)))
"#;
        MatrixTransportConfig {
            command: vec![
                "python3".into(),
                "-c".into(),
                script.into(),
                state.to_string_lossy().into_owned(),
            ],
            source: MatrixDestination::Body {
                being_ref: being('A'),
                embodiment_id: "embodiment:source".into(),
            },
            timeout_seconds: 5,
            native_funding_binding: None,
            native_attention_host_restrictions: Default::default(),
            native_host_restrictions: None,
        }
    }

    fn write(state: &std::path::Path, members: Value) {
        std::fs::write(state, members.to_string()).unwrap();
    }

    #[tokio::test]
    async fn members_are_listed_live_without_the_being_itself() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("members.json");
        write(
            &state,
            json!([
                {"being_ref":being('A'),"home":"self@host-a.example"},
                {"being_ref":being('B'),"home":"peer@host-b.example"},
                {"being_ref":being('C'),"home":"twin@host-c.example"},
                {"being_ref":being('D'),"home":"twin@host-d.example"},
            ]),
        );
        let config = transport(&state);
        let targets = resolve(&config).await.unwrap();
        let names = targets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
        assert_eq!(
            names,
            ["peer", "twin@host-c.example", "twin@host-d.example"],
            "Labels come from the signed home address; shared local parts use the address"
        );
        assert!(targets.iter().all(|t| t.destination.being() != being('A')));
        assert_eq!(
            select(&targets, "Peer", false).unwrap().destination,
            MatrixDestination::Being {
                being_ref: being('B')
            }
        );
        assert_eq!(
            select(&targets, "peer@host-b.example", true).unwrap().name,
            "peer"
        );
        assert!(select(&targets, &being('C'), false).is_ok());
        assert!(select(&targets, "twin", false).is_err());
        assert!(select(&targets, "self", false).is_err());
        assert!(
            select(&targets, "peer", true).is_err(),
            "A bare label shared with a local topic needs the address"
        );
        assert_eq!(listed(&config).await.unwrap(), targets);
        assert_eq!(
            historical_name(&config, &being('B')).as_deref(),
            Some("peer")
        );
    }

    #[tokio::test]
    async fn a_removed_member_is_no_longer_reachable() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("members.json");
        let config = transport(&state);
        write(
            &state,
            json!([{"being_ref":being('E'),"home":"leaving@host-e.example"}]),
        );
        let before = resolve(&config).await.unwrap();
        assert!(select(&before, "leaving", false).is_ok());
        // The adopted removal leaves only the remaining member.
        write(
            &state,
            json!([{"being_ref":being('F'),"home":"staying@host-f.example"}]),
        );
        let after = resolve(&config).await.unwrap();
        assert!(select(&after, "leaving", false).is_err());
        assert!(select(&after, &being('E'), false).is_err());
        assert!(select(&after, "staying", false).is_ok());
    }

    #[tokio::test]
    async fn an_unavailable_source_is_a_clear_error_with_no_stale_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("members.json");
        let config = transport(&state);
        write(
            &state,
            json!([{"being_ref":being('G'),"home":"known@host-g.example"}]),
        );
        assert_eq!(resolve(&config).await.unwrap().len(), 1);
        std::fs::remove_file(&state).unwrap();
        let error = resolve(&config).await.unwrap_err().to_string();
        assert!(error.contains(UNAVAILABLE), "{error}");
        assert!(
            listed(&config).await.is_err(),
            "No earlier answer is reused"
        );
        // A retained message keeps its historical label; nothing is selectable.
        assert_eq!(
            historical_name(&config, &being('G')).as_deref(),
            Some("known")
        );
        // An oversized or malformed answer is refused, not truncated.
        let many = (0..=MAX_MEMBERS)
            .map(|n| json!({"being_ref":format!("dm:being:v1:{n:0>43}"),"home":format!("m{n}@host.example")}))
            .collect::<Vec<_>>();
        write(&state, Value::Array(many));
        assert!(resolve(&config).await.is_err());
        write(
            &state,
            json!([{"being_ref":being('H'),"home":"Not An Address"}]),
        );
        assert!(resolve(&config).await.is_err());
    }

    /// A host that records each start and answers after `delay` seconds.
    fn counting(
        state: &std::path::Path,
        count: &std::path::Path,
        delay: f64,
    ) -> MatrixTransportConfig {
        let script = r#"
import json, sys, time
assert sys.argv[-1] == "--members", sys.argv
with open(sys.argv[2], "a") as f:
    f.write("x")
time.sleep(float(sys.argv[3]))
with open(sys.argv[1]) as f:
    members = json.load(f)
print(json.dumps(dict(schema="daimon-gateway.matrix-members/v1", tribe_ref="tribe:fixture", members=members)))
"#;
        let mut config = transport(state);
        config.command = vec![
            "python3".into(),
            "-c".into(),
            script.into(),
            state.to_string_lossy().into_owned(),
            count.to_string_lossy().into_owned(),
            delay.to_string(),
        ];
        config
    }

    #[tokio::test]
    async fn concurrent_cold_capabilities_share_one_host_process() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("members.json");
        let count = directory.path().join("count");
        write(
            &state,
            json!([{"being_ref":being('J'),"home":"once@host-j.example"}]),
        );
        let config = counting(&state, &count, 0.3);
        let (a, b, c, d) = tokio::join!(
            listed(&config),
            listed(&config),
            listed(&config),
            listed(&config)
        );
        for result in [a, b, c, d] {
            assert_eq!(result.unwrap()[0].name, "once");
        }
        assert_eq!(std::fs::read_to_string(&count).unwrap(), "x");
    }

    #[tokio::test]
    async fn a_cold_capabilities_read_stops_when_its_request_closes() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("members.json");
        let count = directory.path().join("count");
        write(
            &state,
            json!([{"being_ref":being('K'),"home":"slow@host-k.example"}]),
        );
        let mut config = counting(&state, &count, 30.0);
        config.timeout_seconds = 60;
        let closed = CancellationToken::new();
        let shutdown = CancellationToken::new();
        let started = std::time::Instant::now();
        let close = closed.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            close.cancel();
        });
        let error = listed_until(&config, &closed, &shutdown)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("closed"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let shutdown_first = CancellationToken::new();
        shutdown_first.cancel();
        assert!(
            listed_until(&config, &CancellationToken::new(), &shutdown_first)
                .await
                .unwrap_err()
                .to_string()
                .contains("shutdown")
        );
    }
}
