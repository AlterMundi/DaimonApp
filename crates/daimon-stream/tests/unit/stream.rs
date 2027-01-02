use rusqlite::{Connection, OpenFlags};

use super::{Error, FILE, Index, Line, Words};

fn line(seq: i64, key: &str) -> Line {
    Line {
        seq,
        kind: "original".into(),
        source: "core_originals".into(),
        key: key.into(),
        at: "2027-01-01T00:00:00.000Z".into(),
        shown: Some("1:2".into()),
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
fn a_row_that_is_not_as_it_was_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = Index::open(&dir.path().join(FILE), "100").unwrap();
    let whole = line(1, "a");
    let mut bare = whole.clone();
    bare.words = None;
    assert!(index.put(std::slice::from_ref(&bare)).unwrap().is_empty());
    assert!(index.put(std::slice::from_ref(&whole)).unwrap().is_empty());
    // it is not taken from it, nor changed
    assert!(index.put(&[bare]).unwrap().is_empty());
    let mut wrong = whole.clone();
    wrong.words.as_mut().unwrap().id = "b".into();
    let (mut late, mut moved) = (whole.clone(), whole.clone());
    late.at = "2027-01-01T00:00:01.000Z".into();
    moved.shown = Some("1:3".into());
    let wrong = [wrong, late, moved];
    assert_eq!(index.put(&wrong).unwrap(), wrong);
    // what is told beside its words now takes the place of what was told
    let mut told = whole;
    told.links = r#"{"only_start":true}"#.into();
    told.words = None;
    assert!(index.put(std::slice::from_ref(&told)).unwrap().is_empty());
    let has: (String, String, String, String) = (index.conn)
        .query_row("SELECT id,at,shown,links FROM stream", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    let has = [has.0, has.1, has.2, has.3];
    assert_eq!(has, ["a", "2027-01-01T00:00:00.000Z", "1:2", &*told.links]);
}

/// The entry of its conversation reads its own rows as it starts: one that was
/// brought of before has other words, and says of whom they are. One that was
/// brought with nothing to read gets what its entry says.
#[test]
fn what_was_brought_of_before_stays() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = Index::open(&dir.path().join(FILE), "100").unwrap();
    let (mut brought, mut bare) = (line(1, "a"), line(2, "b"));
    brought.words.as_mut().unwrap().id = "o-moved-a".into();
    brought.links = r#"{"role":"peer"}"#.into();
    bare.words = None;
    index.put(&[brought, bare]).unwrap();
    let conn = &index.conn;
    conn.execute("UPDATE stream SET moved=1", []).unwrap();
    assert!(index.put(&[line(1, "a"), line(2, "b")]).unwrap().is_empty());
    let has = |seq: i64| -> (String, String) {
        (index.conn)
            .query_row("SELECT id,links FROM stream WHERE seq=?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    };
    assert_eq!(has(1), ("o-moved-a".into(), r#"{"role":"peer"}"#.into()));
    assert_eq!(has(2), ("b".into(), "{}".into()));
    let other = line(3, "a");
    assert_eq!(index.put(std::slice::from_ref(&other)).unwrap(), [other]);
}

/// What there is to see of a database, without changing it.
fn seen(path: &std::path::Path) -> (Vec<u8>, String, i64, u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let one = |sql| conn.query_row(sql, [], |r| r.get(0)).unwrap();
    let journal = one("PRAGMA journal_mode");
    let tables = conn
        .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
        .unwrap();
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    (std::fs::read(path).unwrap(), journal, tables, mode)
}

#[test]
fn one_that_is_refused_is_left_as_it_is() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let one = Index::open(&path, "100").unwrap();
    assert_eq!(seen(&path).3 & 0o777, 0o600);
    (one.conn)
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    let open = || std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(&path, open()).unwrap();
    let before = seen(&path);
    assert!(matches!(Index::open(&path, "200"), Err(Error::Another(w)) if w == "100"));
    assert_eq!(seen(&path), before);
    one.conn.pragma_update(None, "user_version", 2).unwrap();
    let before = seen(&path);
    assert!(matches!(Index::open(&path, "100"), Err(Error::Later(2))));
    assert_eq!(seen(&path), before);

    // a database of something else, with no version
    let path = dir.path().join("other.sqlite3");
    let other = Connection::open(&path).unwrap();
    other.execute_batch("CREATE TABLE mine(a)").unwrap();
    std::fs::set_permissions(&path, open()).unwrap();
    let before = seen(&path);
    assert!(matches!(Index::open(&path, "100"), Err(Error::Other)));
    assert_eq!(seen(&path), before);

    // and ones that say that they are it and are not
    for (name, like) in [
        (
            "stream",
            "CREATE TABLE being(one, person, epoch); INSERT INTO being VALUES(1,'100','e');
                    CREATE TABLE stream(irrelevant);",
        ),
        (
            "epoch",
            "CREATE TABLE being(person); INSERT INTO being VALUES('100');",
        ),
        ("nobody", "CREATE TABLE being(one, person, epoch);"),
    ] {
        let path = dir.path().join(name);
        let other = Connection::open(&path).unwrap();
        if name != "stream" {
            let columns = "seq,kind,source,key,at,shown,core,doc,id,part,links,moved";
            other
                .execute_batch(&format!("CREATE TABLE stream({columns})"))
                .unwrap();
        }
        other.execute_batch(like).unwrap();
        other.pragma_update(None, "user_version", 1).unwrap();
        std::fs::set_permissions(&path, open()).unwrap();
        let before = seen(&path);
        assert!(
            matches!(Index::open(&path, "100"), Err(Error::Other)),
            "{name}"
        );
        assert_eq!(seen(&path), before);
    }
}

#[test]
fn several_that_make_it_at_once_all_have_it() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..200 {
        let path = dir.path().join(format!("{n}.sqlite3"));
        std::thread::scope(|all| {
            for _ in 0..4 {
                all.spawn(|| drop(Index::open(&path, "1").unwrap()));
            }
        });
    }
}
