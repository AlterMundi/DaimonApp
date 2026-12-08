//! The plan reference gate against a fixture work record tool that keeps
//! the real `work_record.py` exit codes, so no daimon-matrix checkout is
//! needed: 0 open, 3 closed, 4 conflict, 2 unknown, 5 no record.
use super::super::tests::cold_interaction_config;
use super::*;
use crate::store::PLAN_REF_REQUIRED;
use serde_json::json;
use std::path::PathBuf;

const HUMAN: i64 = 100;

/// `items.json` in the record root maps an alias to its state; every call
/// is logged. `new` appends an open item and prints "alias uuid".
const TOOL: &str = r#"
import json, os, sys
args = sys.argv[1:]
root = args[args.index("--root") + 1]
with open(os.path.join(os.path.dirname(root), "calls.jsonl"), "a") as log:
    log.write(json.dumps(args) + "\n")
if not os.path.isdir(root):
    sys.stderr.write("work_record: no work record at the given root\n")
    sys.exit(5)
path = os.path.join(root, "items.json")
items = json.load(open(path)) if os.path.exists(path) else {}
command = [a for a in args if not a.startswith("--")]
if "ref" in args:
    alias = args[args.index("ref") + 1].lower()
    alias = items.get("by-id:" + alias, alias)
    if alias not in items:
        sys.stderr.write("work_record: unknown item\n")
        sys.exit(2)
    state = items[alias]
    print(json.dumps(dict(alias=alias, item="00000000-0000-0000-0000-000000000000",
                          title="Fixture", state=state, open=state == "open")))
    sys.exit(0 if state == "open" else 4 if state == "conflict" else 3)
if "new" in args:
    alias = "cg-%08x" % (0xbeef0000 + len(items))
    items[alias] = "open"
    if "--item-id" in args:
        items["by-id:" + args[args.index("--item-id") + 1]] = alias
    json.dump(items, open(path, "w"))
    print(alias, "00000000-0000-0000-0000-00000000beef")
    sys.exit(0)
sys.exit(2)
"#;

struct Record {
    _root: tempfile::TempDir,
    dir: PathBuf,
    app: App,
}

impl Record {
    async fn new(configured: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_owned();
        let record = dir.join("record");
        std::fs::create_dir_all(&record).unwrap();
        std::fs::write(
            record.join("items.json"),
            json!({"cg-1a2b3c4d":"open","cg-0000dead":"done","cg-0000c0de":"conflict"}).to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("tool.py"), TOOL).unwrap();
        let mut config = cold_interaction_config(dir.join("app.sqlite"), dir.clone(), HUMAN);
        if configured {
            config.interaction.as_mut().unwrap().work_record = Some(
                serde_json::from_value(json!({
                    "root": record,
                    "command": ["python3", dir.join("tool.py")],
                    "timeout_seconds": 10
                }))
                .unwrap(),
            );
        }
        let app = App::bootstrap(config).await.unwrap();
        Self {
            _root: root,
            dir,
            app,
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn require(&self, original: Option<&str>, args: Value) -> Result<()> {
        let mut args = args;
        let arg = take(&mut args);
        assert_eq!(args, json!({}), "plan arguments are removed");
        require(
            &self.app.shared,
            HUMAN,
            original,
            &arg,
            "session_request",
            Some("r-1"),
        )
        .await
    }

    fn recorded(&self, original: &str) -> Option<String> {
        self.app
            .shared
            .store
            .plan_ref_recorded(HUMAN, original)
            .unwrap()
    }
}

fn refusal(result: Result<()>) -> String {
    let error = result.unwrap_err();
    assert!(error.is::<PlanRefRefused>(), "{error:#}");
    let line = error.to_string();
    assert!(!line.contains('\n'), "one line: {line}");
    line
}

fn python3() -> bool {
    std::process::Command::new("python3")
        .arg("-c")
        .arg("")
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn plan_arguments_and_goal_actions() {
    let mut args = json!({"plan_ref":"cg-1a2b3c4d","agreement":"Ship it","text":"kept"});
    let arg = take(&mut args);
    assert_eq!(args, json!({"text":"kept"}));
    assert_eq!(arg.plan_ref.as_deref(), Some("cg-1a2b3c4d"));
    assert_eq!(arg.agreement.as_deref(), Some("Ship it"));
    assert!(take(&mut json!("not an object")).plan_ref.is_none());
    for good in [
        "cg-1a2b3c4d",
        "CG-1A2B3C4D",
        "cg-1a2b3c4d5e6f",
        "0190f3c2-7d4b-7a3c-9e1f-1234567890ab",
    ] {
        assert!(well_formed(good), "{good}");
    }
    for bad in [
        "",
        "cg",
        "cg-xyz12345",
        "1g-1a2b3c4d",
        "cg-1a2",
        "cg 1a2b3c4d",
    ] {
        assert!(!well_formed(bad), "{bad}");
    }
    for action in ["set", "start", "Resume", "replace", "edit"] {
        assert!(goal_activates(Some(action)), "{action}");
    }
    for action in [Some("status"), Some("pause"), Some("clear"), None] {
        assert!(!goal_activates(action), "{action:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unconfigured_record_leaves_dispatch_ungated() {
    let record = Record::new(false).await;
    record.require(Some("telegram:1"), json!({})).await.unwrap();
    record.require(None, json!({})).await.unwrap();
    assert!(record.recorded("telegram:1").is_none());
    let mut capabilities = json!({"operations":{"session_request":{"arguments":{}}}});
    let before = capabilities.clone();
    document(&record.app.shared, &mut capabilities);
    assert_eq!(capabilities, before);
    assert!(record.calls().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn plan_ref_is_validated_once_then_inherited() {
    if !python3() {
        eprintln!("python3 unavailable: skipping the work record fixture");
        return;
    }
    let record = Record::new(true).await;
    // Refused without a reference: the exact fix, no record call.
    let line = refusal(record.require(Some("telegram:1"), json!({})).await);
    assert_eq!(line, PLAN_REF_REQUIRED);
    assert!(line.contains("plan_ref (e.g. cg-1a2b3c4d)") && line.contains("agreement:"));
    assert!(record.calls().is_empty());
    assert!(record.recorded("telegram:1").is_none());
    // Admitted with an open reference (case-insensitive), validated locally.
    record
        .require(Some("telegram:1"), json!({"plan_ref":"CG-1A2B3C4D"}))
        .await
        .unwrap();
    assert_eq!(
        record.recorded("telegram:1").as_deref(),
        Some("cg-1a2b3c4d")
    );
    let calls = record.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(&calls[0][2..], ["ref", "CG-1A2B3C4D"]);
    assert_eq!(calls[0][0], "--root");
    // Inherited by later dispatches of the same original: no argument and
    // no further record call.
    record.require(Some("telegram:1"), json!({})).await.unwrap();
    record
        .require(Some("telegram:1"), json!({"plan_ref":"cg-0000dead"}))
        .await
        .unwrap();
    assert_eq!(record.calls().len(), 1);
    assert_eq!(
        record.recorded("telegram:1").as_deref(),
        Some("cg-1a2b3c4d")
    );
    // A different original needs its own reference.
    assert_eq!(
        refusal(record.require(Some("telegram:2"), json!({})).await),
        PLAN_REF_REQUIRED
    );
}

#[cfg(unix)]
#[tokio::test]
async fn refused_references_name_their_reason() {
    if !python3() {
        eprintln!("python3 unavailable: skipping the work record fixture");
        return;
    }
    let record = Record::new(true).await;
    let cases = [
        ("cg-0000dead", "is closed"),
        ("cg-0000c0de", "in conflict"),
        ("cg-99999999", "unknown in this work record"),
        ("not a ref", "is not an item alias"),
    ];
    for (reference, reason) in cases {
        let line = refusal(
            record
                .require(Some("telegram:3"), json!({"plan_ref":reference}))
                .await,
        );
        assert!(line.contains(reason), "{reference}: {line}");
    }
    // The malformed reference never reached the tool.
    assert_eq!(record.calls().len(), 3);
    assert!(record.recorded("telegram:3").is_none());
    // An unreadable record never blocks work: the well-formed reference is
    // accepted (and the failure logged).
    std::fs::rename(record.dir.join("record"), record.dir.join("moved")).unwrap();
    record
        .require(Some("telegram:3"), json!({"plan_ref":"cg-1a2b3c4d"}))
        .await
        .unwrap();
    assert_eq!(
        record.recorded("telegram:3").as_deref(),
        Some("cg-1a2b3c4d")
    );
    // An agreement that cannot be recorded leaves the dispatch ungated.
    record
        .require(Some("telegram:8"), json!({"agreement":"Something new"}))
        .await
        .unwrap();
    assert!(record.recorded("telegram:8").is_none());
    // A turn answering no single human original is never gated or queried.
    let before = record.calls().len();
    record.require(None, json!({})).await.unwrap();
    assert_eq!(record.calls().len(), before);
}

#[cfg(unix)]
#[tokio::test]
async fn agreement_records_a_new_item_in_the_same_call() {
    if !python3() {
        eprintln!("python3 unavailable: skipping the work record fixture");
        return;
    }
    let record = Record::new(true).await;
    record
        .require(
            Some("telegram:4"),
            json!({"agreement":"Gate fresh work dispatch on a plan reference"}),
        )
        .await
        .unwrap();
    let created = record.recorded("telegram:4").unwrap();
    assert!(created.starts_with("cg-beef"), "{created}");
    let calls = record.calls();
    // One existence check of the derived item id, then its creation.
    assert_eq!(calls.len(), 2);
    let call = &calls[1];
    assert!(call.iter().any(|a| a == "new"));
    let title = call.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        call[title + 1],
        "Gate fresh work dispatch on a plan reference"
    );
    let origin = call.iter().position(|a| a == "--origin").unwrap();
    assert_eq!(call[origin + 1], "telegram:4");
    assert!(call.iter().any(|a| a == "--actor"));
    // The created item is open in the record and inherited from now on.
    record.require(Some("telegram:4"), json!({})).await.unwrap();
    assert_eq!(record.calls().len(), 2);
    // A retry of the same agreement whose admission failed cites the same
    // item instead of creating another.
    let arg = PlanArg {
        plan_ref: None,
        agreement: Some("Retry me".into()),
    };
    let first = gate(
        &record.app.shared,
        HUMAN,
        Some("telegram:6"),
        &arg,
        "session_request",
    )
    .await
    .unwrap()
    .unwrap()
    .supplied;
    let second = gate(
        &record.app.shared,
        HUMAN,
        Some("telegram:6"),
        &arg,
        "session_request",
    )
    .await
    .unwrap()
    .unwrap()
    .supplied;
    assert_eq!(first, second);
    assert_eq!(
        record
            .calls()
            .iter()
            .filter(|c| c.iter().any(|a| a == "new"))
            .count(),
        2
    );
    // Bounded: at most 200 characters, one line.
    for agreement in ["x".repeat(201), "two\nlines".into(), "  ".into()] {
        let line = refusal(
            record
                .require(Some("telegram:5"), json!({"agreement":agreement}))
                .await,
        );
        assert!(line.contains("agreement must be one line"), "{line}");
    }
    assert_eq!(
        record
            .calls()
            .iter()
            .filter(|c| c.iter().any(|a| a == "new"))
            .count(),
        2
    );
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_document_the_gated_operations_only() {
    let record = Record::new(true).await;
    let mut capabilities = json!({"operations":{
        "session_request":{"arguments":{}},"create":{},"workflow_declare":{},
        "session_requests":{},"inputs":{},"session_request_cancel":{}}});
    document(&record.app.shared, &mut capabilities);
    let operations = capabilities["operations"].as_object().unwrap();
    for gated in ["session_request", "create", "workflow_declare"] {
        assert!(
            operations[gated]["plan_reference"]["plan_ref"].is_string(),
            "{gated}"
        );
    }
    for read in ["session_requests", "inputs", "session_request_cancel"] {
        assert!(operations[read].get("plan_reference").is_none(), "{read}");
    }
}
