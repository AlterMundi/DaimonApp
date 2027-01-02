use super::{Conversation, Error, Index, Line, Reader, Words};
use crate::FILE;

fn line(seq: i64, shown: Option<&str>) -> Line {
    Line {
        seq,
        kind: "original".into(),
        source: "core_originals".into(),
        key: seq.to_string(),
        at: "t".into(),
        shown: shown.map(str::to_owned),
        words: None,
        links: "{}".into(),
    }
}

#[test]
fn a_page_goes_both_ways_and_says_what_is_beyond_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    assert!(Reader::open(&path, "100").is_err());
    assert!(!path.exists(), "who reads it does not make it");
    let mut index = Index::open(&path, "100").unwrap();
    let all: Vec<_> = (1..=7)
        .map(|n| {
            line(
                n * 10,
                [None, Some("a"), Some("b")][usize::try_from(n).unwrap() % 3],
            )
        })
        .collect();
    assert!(index.put(&all).unwrap().is_empty());
    assert!(matches!(Reader::open(&path, "200"), Err(Error::Another(_))));
    let reader = Reader::open(&path, "100").unwrap();
    assert_eq!(reader.epoch().unwrap(), index.epoch().unwrap());
    let got = |page: super::Page| {
        let seqs: Vec<_> = page.rows.iter().map(|r| r.seq).collect();
        (seqs, page.more, page.earlier)
    };
    assert_eq!(
        got(reader.after(0, 3).unwrap()),
        (vec![10, 20, 30], true, false)
    );
    assert_eq!(
        got(reader.after(40, 3).unwrap()),
        (vec![50, 60, 70], false, false)
    );
    assert_eq!(got(reader.after(70, 3).unwrap()), (vec![], false, false));
    assert_eq!(
        got(reader.before(0, None, 3).unwrap()),
        (vec![50, 60, 70], false, true)
    );
    assert_eq!(
        got(reader.before(40, None, 3).unwrap()),
        (vec![10, 20, 30], true, false)
    );
    assert_eq!(
        got(reader.before(10, None, 3).unwrap()),
        (vec![], true, false)
    );
    // of one conversation: what is later is of any
    assert_eq!(
        got(reader.before(0, Some("b"), 1).unwrap()),
        (vec![50], true, true)
    );
    assert_eq!(
        got(reader.before(50, Some("b"), 1).unwrap()),
        (vec![20], true, false)
    );
    assert_eq!(reader.one(30).unwrap().as_ref(), all.get(2));
    assert_eq!(reader.one(35).unwrap(), None);
    assert_eq!(reader.numbers(30, 2).unwrap(), [40, 50]);
}

#[test]
fn what_is_new_for_the_person_is_what_they_said_or_were_told_later() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let mut index = Index::open(&path, "100").unwrap();
    let reader = Reader::open(&path, "100").unwrap();
    let told = |seq: i64, kind: &str, links: &str| Line {
        kind: kind.into(),
        at: format!("2027-01-01T00:00:{seq:02}.500Z"),
        words: Some(Words {
            core: "a".into(),
            doc: "original",
            id: seq.to_string(),
            part: None,
        }),
        links: links.into(),
        ..line(seq, Some("a"))
    };
    let all = [
        told(10, "original", r#"{"role":"human"}"#),
        // what the system says there, and what waits for them, are notices
        told(20, "reply", r#"{"kind":"notice"}"#),
        // of others, and for others
        told(30, "original", r#"{"role":"peer"}"#),
        told(40, "reply", r#"{"internal":true}"#),
        told(50, "status", "{}"),
    ];
    index.put(&all).unwrap();
    let start = 1_798_761_600_000; // 2027-01-01
    for (after, news) in [(0, true), (10_500, true), (20_499, true), (20_500, false)] {
        assert_eq!(reader.news("a", start + after).unwrap(), news, "{after}");
    }
    assert!(!reader.news("b", 0).unwrap());
}

#[test]
fn what_is_known_of_a_conversation_is_the_last_that_was_said() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let mut index = Index::open(&path, "100").unwrap();
    let reader = Reader::open(&path, "100").unwrap();
    assert!(reader.conversations().unwrap().is_empty());
    let one = |id: &str, topic: Option<&str>, session| Conversation {
        id: id.into(),
        topic: topic.map(str::to_owned),
        session,
        store: "/a/core.sqlite".into(),
        name: "A".into(),
        status: None,
    };
    let (new, other) = (one("a", None, None), one("b", Some("t2"), Some(5)));
    let named = one("a", Some("t1"), Some(4));
    let named = Conversation {
        name: "B".into(),
        status: Some("127.0.0.1:1".into()),
        ..named
    };
    for c in [&new, &other, &named, &named] {
        index.knows(c).unwrap();
    }
    assert_eq!(reader.conversations().unwrap(), [named, other]);
    // one that an earlier release made has none, until this one opens it
    index
        .conn
        .execute_batch("DROP TABLE conversations")
        .unwrap();
    assert!(reader.conversations().unwrap().is_empty());
    drop(index);
    let mut index = Index::open(&path, "100").unwrap();
    index.knows(&new).unwrap();
    assert_eq!(reader.conversations().unwrap(), [new]);
}

/// As the dashboard works it out (`Provider.identity`).
#[test]
fn a_topic_is_called_as_the_dashboard_does() {
    let native = Some("019a-b");
    assert_eq!(
        crate::topic(5, -1001, Some(8), native),
        "a152258b9ffcdb48aefa7183"
    );
    assert_eq!(crate::topic(7, 160, None, None), "752f57b20fbf2d7ffd1434a9");
}
