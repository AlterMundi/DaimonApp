//! #2054: a refused host adapter outcome is logged by its reason code only.
//! Included from `src/app/matrix.rs`.
use super::*;

fn config(script: &str, timeout_seconds: u64) -> crate::interaction::MatrixTransportConfig {
    crate::interaction::MatrixTransportConfig {
        command: vec!["python3".into(), "-c".into(), script.into()],
        source: MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:source".into(),
        },
        timeout_seconds,
        native_funding_binding: None,
        native_attention_host_restrictions: Default::default(),
        native_host_restrictions: None,
    }
}

#[test]
fn only_the_class_and_reason_code_of_a_refusal_are_kept() {
    let refusal = |raw: &str| adapter_refusal(raw.as_bytes());
    assert_eq!(
        refusal("{\"error\": \"MatrixExecutionError\", \"reason\": \"mailbox_report_invalid\"}\n"),
        (
            "MatrixExecutionError".into(),
            "mailbox_report_invalid".into()
        )
    );
    assert_eq!(
        refusal("noise before\n{\"error\": \"OSError\"}\n\n"),
        ("OSError".into(), "none".into())
    );
    // Content never passes as a code, and an unknown record is not read.
    for raw in [
        "{\"error\": \"MatrixExecutionError\", \"reason\": \"text of a peer\"}",
        "{\"error\": \"/home/someone/binding.json\", \"reason\": \"Bad\"}",
        "{\"error\": \"OSError\", \"detail\": \"/home/someone\"}",
        "Traceback (most recent call last):\n  File \"/srv/x.py\"",
        "",
    ] {
        let (error, reason) = refusal(raw);
        assert!(
            matches!(error.as_str(), "unreported" | "MatrixExecutionError"),
            "{raw}"
        );
        assert_eq!(reason, "none", "{raw}");
    }
}

#[tokio::test]
async fn a_refusal_keeps_its_unconfirmed_outcome() {
    let refused = config(
        "import sys,json;print(json.dumps({'error':'MatrixExecutionError','reason':'mailbox_delivery_unknown'}),file=sys.stderr);sys.exit(1)",
        5,
    );
    let error = host_command_mode(&refused, &json!({}), Some("--response-status"))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<InboxFailure>(),
        Some(&InboxFailure::AdapterOutcomeUnconfirmed)
    );
}

#[tokio::test]
async fn adapter_diagnostics_never_block_or_delay_its_outcome() {
    // A full stderr pipe is drained instead of blocking the adapter.
    let talkative = config(
        "import sys,json;sys.stderr.write('x'*262144);sys.stderr.flush();print(json.dumps({'ok':True}))",
        5,
    );
    assert_eq!(
        host_command_mode(&talkative, &json!({}), Some("--inbox"))
            .await
            .unwrap(),
        json!({"ok": true})
    );
    // A descendant holding only stderr open does not hold the outcome.
    let lingering = config(
        "import subprocess,sys,json;subprocess.Popen([sys.executable,'-c','import time;time.sleep(4)'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL);print(json.dumps({'ok':True}))",
        3,
    );
    let started = std::time::Instant::now();
    assert_eq!(
        host_command_mode(&lingering, &json!({}), Some("--inbox"))
            .await
            .unwrap(),
        json!({"ok": true})
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn refusal_near_deadline_with_descendant_holding_stderr_is_unconfirmed_not_deadline() {
    let refused_near_deadline = config(
        "import subprocess,sys,json,time;subprocess.Popen([sys.executable,'-c','import time;time.sleep(4)'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL);time.sleep(0.85);print(json.dumps({'error':'MatrixExecutionError','reason':'mailbox_delivery_unknown'}),file=sys.stderr,flush=True);sys.exit(1)",
        1,
    );
    let started = std::time::Instant::now();
    let error = host_command_mode(&refused_near_deadline, &json!({}), Some("--body-status"))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<InboxFailure>(),
        Some(&InboxFailure::AdapterOutcomeUnconfirmed)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}
