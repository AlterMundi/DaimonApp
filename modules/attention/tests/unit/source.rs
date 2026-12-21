use super::*;

fn items(read: &Read) -> (&[ObservedItem], bool) {
    match read {
        Read::Items { items, partial } => (items, partial.is_none()),
        Read::Failed { reason } => panic!("{reason}"),
        Read::Inbox(_) => panic!("not a report"),
    }
}

#[test]
fn rewording_an_open_incident_keeps_its_revision() {
    let doc = |summary: &str, sev: &str| {
        json!({"incidents": [{"producer_id": "p", "incident_id": "i1",
            "processing_state": "open", "severity": sev, "summary": summary,
            "updated_at": summary.len()}]})
    };
    let ptr = vec!["/incidents".to_string()];
    let a = project(&doc("disk 86%", "warning"), &ptr, Projection::IncidentSet);
    let b = project(
        &doc("disk at 87%", "warning"),
        &ptr,
        Projection::IncidentSet,
    );
    let c = project(
        &doc("disk at 99%", "critical"),
        &ptr,
        Projection::IncidentSet,
    );
    let rev = |r: &Read| items(r).0[0].revision();
    assert_eq!(rev(&a), rev(&b));
    assert_ne!(rev(&a), rev(&c));
    assert_eq!(items(&c).0[0].severity, Some(Severity::Critical));
}

#[test]
fn a_truncated_report_is_an_incomplete_read() {
    let doc = json!({"truncated": true, "incidents": [{"incident_id": "i1"}]});
    let r = project(&doc, &["/incidents".into()], Projection::IncidentSet);
    assert!(!items(&r).1);
    let missing = project(&json!({}), &["/x".into()], Projection::Whole);
    assert!(matches!(missing, Read::Failed { .. }));
}

#[test]
fn a_resolved_incident_is_closed_and_other_fields_are_whole() {
    let doc = json!({"incidents": [{"incident_id": "i1", "processing_state": "resolved"}],
                     "level": 3});
    let r = project(
        &doc,
        &["/incidents".into(), "/level".into()],
        Projection::IncidentSet,
    );
    let (list, complete) = items(&r);
    assert!(complete);
    assert!(!list[0].open);
    assert_eq!(list[1].scope, "/level");
    assert!(list[1].open);
}

#[test]
fn a_report_file_is_read_as_a_regular_bounded_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.json");
    std::fs::write(&path, br#"{"assessment": {"level": "ok"}}"#).unwrap();
    let mut source = ReportFile {
        id: "sysops".into(),
        path: path.clone(),
        pointers: vec!["/assessment".into()],
        projection: Projection::Whole,
    };
    let o = source.poll(1);
    assert_eq!(items(&o.read).0.len(), 1);
    std::fs::write(
        &path,
        vec![b' '; usize::try_from(MAX_REPORT_BYTES).unwrap() + 1],
    )
    .unwrap();
    assert!(matches!(source.poll(2).read, Read::Failed { .. }));
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    source.path = link;
    assert!(matches!(source.poll(3).read, Read::Failed { .. }));
}

/// review #1855 §3: the same producer and id in two receiving scopes
/// are two incidents.
#[test]
fn receiving_scopes_are_part_of_an_incidents_identity() {
    let doc = json!({"receiving_scope": "home", "incidents": [
        {"producer_id": "p", "incident_id": "i1"},
        {"producer_id": "p", "incident_id": "i1", "receiving_scope": "other"}]});
    let r = project(&doc, &["/incidents".into()], Projection::IncidentSet);
    let (list, complete) = items(&r);
    assert!(complete);
    assert_ne!(list[0].scope, list[1].scope);
}

/// §3: an attention report reads only the selected lists.
#[test]
fn an_attention_report_reads_only_its_pointers() {
    let doc = json!({"items": [{"id": "a"}], "other": [{"id": "b"}]});
    let r = project(&doc, &["/other".into()], Projection::AttentionReport);
    let (list, _) = items(&r);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "b");
    let bad = json!({"items": [{"id": "a"}, {"state": "open"}]});
    let r = project(&bad, &["/items".into()], Projection::AttentionReport);
    assert!(!items(&r).1, "an invalid item makes the read partial");
}

/// §4: evidence is never cut at the source: it is the whole entry.
#[test]
fn evidence_is_the_whole_entry() {
    let entry = json!({"incident_id": "i1", "detail": "d".repeat(70_000)});
    let r = project(
        &json!({"incidents": [entry.clone()]}),
        &["/incidents".into()],
        Projection::IncidentSet,
    );
    let parsed: Value = serde_json::from_str(&items(&r).0[0].evidence).unwrap_or_default();
    assert_eq!(parsed, entry);
}
