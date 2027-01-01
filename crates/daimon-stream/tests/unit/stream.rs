use super::{Error, FILE, Index, Line, Words};

fn line(seq: i64, key: &str) -> Line {
    Line {
        seq,
        kind: "original".into(),
        source: "core_originals".into(),
        key: key.into(),
        at: "2027-01-01T00:00:00.000Z".into(),
        shown: "1:2".into(),
        words: Some(Words {
            core: "1:2".into(),
            doc: "original",
            id: key.into(),
            part: None,
        }),
        links: "{}".into(),
    }
}

#[test]
fn a_row_keeps_its_number_and_nobody_takes_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let mut one = Index::open(&path, "100").unwrap();
    assert!(one.put(&[line(7, "a"), line(3, "b")]).unwrap().is_empty());
    // another entry, with what is there and a hole that it fills
    let mut two = Index::open(&path, "100").unwrap();
    assert_eq!(one.epoch().unwrap(), two.epoch().unwrap());
    assert!(two.put(&[line(7, "a"), line(5, "c")]).unwrap().is_empty());
    let wrong = [line(7, "d"), line(8, "a"), line(9, "e")];
    assert_eq!(two.put(&wrong).unwrap(), wrong[..2]);
    let all: Vec<(i64, String)> = (two.conn)
        .prepare("SELECT seq, key FROM stream ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let all: Vec<_> = all.iter().map(|(n, k)| (*n, k.as_str())).collect();
    assert_eq!(all, [(3, "b"), (5, "c"), (7, "a"), (9, "e")]);
}

#[test]
fn one_of_another_person_or_of_a_later_release_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let one = Index::open(&path, "100").unwrap();
    assert!(matches!(Index::open(&path, "200"), Err(Error::Another(w)) if w == "100"));
    one.conn.pragma_update(None, "user_version", 2).unwrap();
    assert!(matches!(Index::open(&path, "100"), Err(Error::Later(2))));
}
