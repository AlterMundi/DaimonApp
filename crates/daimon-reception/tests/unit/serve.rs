use std::os::unix::fs::PermissionsExt as _;

use daimon_client::{Client, Device as Held, Press};
use daimon_stream::{FILE, Index, Line};
use rusqlite::Connection;

use super::*;
use crate::permits::tests::{ACTS, ALL, authority, says, takes as needs};
use crate::voice::{Reads, Voices};

const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// A being with an index and a device of its person, and how its door is told.
fn one(
    seqs: &[i64],
    gives: bool,
    voice: impl FnOnce(&std::path::Path) -> Option<Reads>,
) -> (tempfile::TempDir, Index, Config) {
    let dir = tempfile::tempdir().unwrap();
    let reads = voice(dir.path());
    let mut index = Index::open(&dir.path().join(FILE), "100").unwrap();
    for seq in seqs {
        assert!(index.put(&[line(*seq)]).unwrap().is_empty());
    }
    let grants = dir.path().join("grants");
    std::fs::create_dir(&grants).unwrap();
    let settings = says(dir.path(), &ALL, true);
    let config = Config {
        person: "100".into(),
        index: dir.path().join(FILE),
        main: gives.then(|| "1:1".into()),
        listen: None,
        devices: Some(Grants {
            folder: grants.clone(),
            settings: settings.clone(),
        }),
        accepts: None,
        files: gives.then(|| dir.path().join("flag.sqlite")),
        alerts: None,
        reads,
        state: None,
        sounds: None,
    };
    let of = |text: &str| {
        let digest = daimon_core::files::digest_of(text.as_bytes()).unwrap().0;
        digest.trim_start_matches("sha256:").to_owned()
    };
    let authority = authority(&settings);
    let grant = json!({"schema": "telecodex.companion-grant/v1", "kind": "app",
        "scope": "interaction_only", "label": "A phone", "device": "phone", "human": 100,
        "authority": authority, "made": 1, "expires": 1, "csrf": SECRET});
    let path = grants.join(format!("{}.json", of(SECRET)));
    std::fs::write(&path, grant.to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    (dir, index, config)
}

/// A being with an index, a device of its person, and its door.
struct Served {
    dir: tempfile::TempDir,
    index: Index,
    at: String,
    follows: tokio::task::JoinHandle<()>,
}

impl Served {
    async fn new(seqs: &[i64]) -> Self {
        Self::that(seqs, false).await
    }

    /// One that also takes what the person writes.
    async fn that(seqs: &[i64], gives: bool) -> Self {
        Self::with(seqs, gives, |_| None).await
    }

    /// The same, with who reads aloud.
    async fn with(
        seqs: &[i64],
        gives: bool,
        voice: impl FnOnce(&std::path::Path) -> Option<Reads>,
    ) -> Self {
        let (dir, index, config) = one(seqs, gives, voice);
        let (app, follows, _) = app(config).unwrap();
        let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listen.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listen, app).await });
        Self {
            dir,
            index,
            at,
            follows,
        }
    }

    /// One that ends when it is told to, and when it did.
    async fn ends(
        seqs: &[i64],
        voice: impl FnOnce(&std::path::Path) -> Option<Reads>,
    ) -> (Self, tokio::sync::oneshot::Sender<()>) {
        let (dir, index, config) = one(seqs, true, voice);
        let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listen.local_addr().unwrap());
        let (end, ends) = tokio::sync::oneshot::channel();
        let ends = async move {
            let _ = ends.await;
        };
        let served = until_end(config, listen, ends, Duration::from_millis(50));
        let follows = tokio::spawn(async move { served.await.unwrap() });
        let served = Self {
            dir,
            index,
            at,
            follows,
        };
        (served, end)
    }
    /// The client that the apps use, as it is.
    fn client(&self) -> Client {
        let held = json!({"origin": "https://h.example", "prefix": "", "expires": 0,
            "authorization": format!("Companion {SECRET}"), "csrf": SECRET});
        let held: Held = serde_json::from_value(held).unwrap();
        Client::at(&self.at, held).unwrap()
    }

    /// What is asked and answered, as it is: `says` are headers.
    async fn raw(&self, path: &str, says: &[(&str, &str)], body: Option<&[u8]>) -> (u16, Value) {
        raw(&self.at, path, says, body).await
    }

    /// The general conversation, and where its entry is.
    fn entry(&mut self) -> std::os::unix::net::UnixListener {
        let at = self.dir.path().join("door.sock");
        self.index.knows(&general()).unwrap();
        let key = daimon_engine_flag::ConversationKey::new("1:1");
        daimon_engine_flag::FlagStore::open(&self.dir.path().join("flag.sqlite"))
            .and_then(|s| s.say_door(&key, &at))
            .unwrap();
        std::os::unix::net::UnixListener::bind(&at).unwrap()
    }

    fn puts(&mut self, seq: i64) {
        assert!(self.index.put(&[line(seq)]).unwrap().is_empty());
    }

    /// What the daimon said in the general conversation, in its core and here.
    fn says(&mut self, seq: i64, kind: &str, text: &str) {
        let core = self.dir.path().join("core.sqlite");
        drop(daimon_core::store::Store::open(&core).unwrap());
        let one = daimon_stream::Conversation {
            store: core.clone(),
            ..general()
        };
        self.index.knows(&one).unwrap();
        let doc = json!({"id": format!("d-{seq}"), "turn": null, "covers": [],
            "audience": {"kind": "everyone"}, "part": 0, "parts": 1, "kind": "answer", "text": text,
            "destination": {"surface": "telegram", "conversation": "1:1", "message": null},
            "created_at": 0, "state": {"state": "published", "message": "1", "at": 0}});
        let sql = "INSERT INTO docs(kind,id,body) VALUES('delivery',?1,?2)";
        let core = Connection::open(core).unwrap();
        core.execute(sql, [format!("d-{seq}"), doc.to_string()])
            .unwrap();
        let line = Line {
            kind: "reply".into(),
            shown: Some("1:1".into()),
            words: Some(daimon_stream::Words {
                core: "1:1".into(),
                doc: "delivery",
                id: format!("d-{seq}"),
                part: None,
            }),
            links: json!({ "kind": kind }).to_string(),
            ..line(seq)
        };
        assert!(self.index.put(&[line]).unwrap().is_empty());
    }

    fn takes_back(&self) {
        let grants = self.dir.path().join("grants");
        for one in std::fs::read_dir(grants).unwrap() {
            std::fs::remove_file(one.unwrap().path()).unwrap();
        }
    }
}

async fn raw(at: &str, path: &str, says: &[(&str, &str)], body: Option<&[u8]>) -> (u16, Value) {
    let http = reqwest::Client::new();
    let url = format!("{at}/api/gateway/v1{path}");
    let mut ask = match body {
        Some(body) => http.post(url).body(body.to_vec()),
        None => http.get(url),
    };
    let who = format!("Companion {SECRET}");
    for (name, value) in [
        ("authorization", who.as_str()),
        ("x-dashboard-csrf", SECRET),
        (UNDERSTANDS_HEADER, "1"),
    ]
    .iter()
    .chain(says)
    {
        ask = ask.header(*name, *value);
    }
    let answer = ask.send().await.unwrap();
    let code = answer.status().as_u16();
    let body = answer.bytes().await.unwrap();
    (code, serde_json::from_slice(&body).unwrap_or_default())
}

impl Drop for Served {
    fn drop(&mut self) {
        self.follows.abort();
    }
}

fn general() -> daimon_stream::Conversation {
    daimon_stream::Conversation {
        id: "1:1".into(),
        topic: Some("t1".into()),
        session: Some(1),
        store: "/none".into(),
        name: "One".into(),
        status: None,
    }
}

fn line(seq: i64) -> Line {
    Line {
        seq,
        kind: "status".into(),
        source: "core_turns".into(),
        key: seq.to_string(),
        at: "2027-01-01T00:00:00.000Z".into(),
        shown: None,
        words: None,
        links: "{}".into(),
    }
}

fn seqs(page: &StreamPage) -> Vec<i64> {
    page.items.iter().map(|i| i.seq).collect()
}

#[tokio::test]
async fn an_app_of_today_reads_it_and_one_that_was_taken_back_does_not() {
    let served = Served::new(&[1, 2, 3]).await;
    let client = served.client();
    let about = client.descriptor().await.unwrap();
    assert!(about.operations.contains_key(operation::STREAM_EVENTS));
    let page = client.stream_before(0, None).await.unwrap();
    assert_eq!((seqs(&page), page.after), (vec![1, 2, 3], 3));
    assert_eq!(seqs(&client.stream_after(1).await.unwrap()), [2, 3]);
    served.takes_back();
    let refused = client.stream_after(0).await;
    assert!(
        matches!(refused, Err(daimon_client::Error::AccessEnded(_))),
        "{refused:?}"
    );
}

/// An app that stays in a phone as it was published, once the door needs a newer one.
#[tokio::test]
async fn an_app_older_than_what_the_door_serves_is_told_no_before_anything_is_done() {
    let (_dir, _index, config) = one(&[1], true, |_| None);
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listen.local_addr().unwrap());
    let (app, follows, _) = app_for(config, daimon_client::v1::UNDERSTANDS + 1).unwrap();
    let serves = tokio::spawn(async move { axum::serve(listen, app).await });
    let held = json!({"origin": "https://h.example", "prefix": "", "expires": 0,
        "authorization": format!("Companion {SECRET}"), "csrf": SECRET});
    let client = Client::at(&at, serde_json::from_value(held).unwrap()).unwrap();
    assert!(!client.is_served().await.unwrap());
    assert!(matches!(
        client.stream_after(0).await,
        Err(daimon_client::Error::Refused(_))
    ));
    // The client as it is: what it wrote did not leave, and it may go by the web.
    let id = "00000000-0000-4000-8000-000000000001";
    let one = json!({"binding": "b".repeat(64), "id": id, "text": "hello"});
    let sent = client
        .submit(&serde_json::from_value(one).unwrap(), Press::new())
        .await;
    assert!(
        matches!(sent, Err(daimon_client::Error::AttemptRefused(_))),
        "{sent:?}"
    );
    // Where stands what it gave here before is still said.
    let path = format!("/originals/{id}");
    assert_ne!(raw(&at, &path, &[], None).await.0, 426);
    assert_eq!(raw(&at, "/originals", &[], None).await.0, 426);
    serves.abort();
    follows.abort();
}

#[tokio::test]
async fn an_app_that_does_not_say_what_it_understands_is_not_served() {
    let served = Served::new(&[1]).await;
    assert!(served.client().is_served().await.unwrap());
    for (says, code) in [("1", 200), ("2", 200), ("0", 426), ("", 426), ("new", 426)] {
        let http = reqwest::Client::new();
        let mut ask = http
            .get(format!("{}/api/gateway/v1", served.at))
            .header("authorization", format!("Companion {SECRET}"));
        if !says.is_empty() {
            ask = ask.header(UNDERSTANDS_HEADER, says);
        }
        assert_eq!(ask.send().await.unwrap().status().as_u16(), code, "{says}");
    }
}

#[tokio::test]
async fn nobody_without_one_credential_is_answered() {
    let served = Served::new(&[1]).await;
    let at = served.at.trim_start_matches("http://").to_owned();
    for (says, path, code) in [
        (String::new(), "/stream", 401),
        (
            format!("Authorization: Bearer {SECRET}\r\n"),
            "/stream",
            401,
        ),
        (
            format!("Authorization: Companion {SECRET}\r\n").repeat(2),
            "/stream",
            401,
        ),
        (
            format!("Authorization: Companion {SECRET}\r\n"),
            "/stream?after=x",
            400,
        ),
        (
            format!("Authorization: Companion {SECRET}\r\n"),
            "/stream/9/text",
            404,
        ),
        (
            format!("Authorization: Companion {SECRET}\r\n"),
            "/stream",
            200,
        ),
    ] {
        let (at, path) = (at.clone(), path.to_owned());
        let got = tokio::task::spawn_blocking(move || {
            use std::io::{Read as _, Write as _};
            let mut to = std::net::TcpStream::connect(at).unwrap();
            let ask = format!(
                "GET /api/gateway/v1{path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{UNDERSTANDS_HEADER}: 1\r\n{says}\r\n"
            );
            to.write_all(ask.as_bytes()).unwrap();
            let mut got = String::new();
            to.read_to_string(&mut got).unwrap();
            got
        });
        let got = got.await.unwrap();
        assert!(got.starts_with(&format!("HTTP/1.1 {code} ")), "{got}");
    }
}

/// Who follows never goes past a row that may still come before another.
#[tokio::test]
async fn what_comes_after_a_hole_is_told_once_it_is_filled() {
    let mut served = Served::new(&[1, 2]).await;
    let client = served.client();
    served.puts(4);
    tokio::time::sleep(LOOKS * 3).await;
    let page = client.stream_after(2).await.unwrap();
    assert_eq!((seqs(&page), page.after, page.more), (vec![], 2, false));
    // who reads it backwards has it, and goes on from before the hole
    let page = client.stream_before(0, None).await.unwrap();
    assert_eq!((seqs(&page), page.after), (vec![1, 2, 4], 2));
    served.puts(3);
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        let page = client.stream_after(2).await.unwrap();
        if seqs(&page) == [3, 4] {
            break;
        }
        assert!(Instant::now() < end, "{page:?}");
        tokio::time::sleep(LOOKS).await;
    }
}

#[tokio::test]
async fn who_waits_is_told_of_what_is_new_and_of_their_end() {
    let mut served = Served::new(&[1]).await;
    let client = served.client();
    let mut changes = client.changes().await.unwrap();
    let stream = |said: Option<Vec<String>>| said.is_some_and(|s| s.iter().any(|w| w == "stream"));
    assert!(stream(changes.next().await.unwrap()));
    served.puts(2);
    let news = tokio::time::timeout(Duration::from_secs(5), changes.next());
    assert!(stream(news.await.unwrap().unwrap()));
    served.takes_back();
    served.puts(3);
    let end = tokio::time::timeout(Duration::from_secs(5), changes.next());
    let end = end.await.unwrap();
    assert!(
        matches!(end, Err(daimon_client::Error::AccessEnded(_))),
        "{end:?}"
    );
}

/// The index is lost and made again, or somebody replaces it: what is read now
/// fails or is of the new one, and the door goes on.
#[tokio::test]
async fn a_door_that_cannot_read_opens_it_again() {
    let served = Served::new(&[1]).await;
    let client = served.client();
    assert!(client.stream_after(0).await.is_ok());
    let path = served.dir.path().join(FILE);
    {
        let other = Connection::open(&path).unwrap();
        other
            .execute_batch("ALTER TABLE stream RENAME TO away")
            .unwrap();
    }
    let refused = client.stream_after(0).await;
    assert!(
        matches!(refused, Err(daimon_client::Error::Unavailable(_))),
        "{refused:?}"
    );
    {
        let other = Connection::open(&path).unwrap();
        other
            .execute_batch("ALTER TABLE away RENAME TO stream")
            .unwrap();
    }
    assert!(client.stream_after(0).await.is_ok());
}

/// As an app of today does it: what it reads first, the file, the message.
#[tokio::test]
async fn an_app_of_today_writes_and_is_told_what_came_of_it() {
    use daimon_client::Error;
    use daimon_client::v1::{OriginalFile, OriginalId, OriginalSubmitted};
    use std::io::{BufRead as _, Write as _};
    let id = "0190aaaa-0000-4000-8000-000000000001";
    let mut served = Served::that(&[1], true).await;
    let at = served.dir.path().join("door.sock");
    let mut one = general();
    served.index.knows(&one).unwrap();
    (one.id, one.topic) = ("1:2".into(), Some("t2".into()));
    served.index.knows(&one).unwrap();
    daimon_engine_flag::FlagStore::open(&served.dir.path().join("flag.sqlite"))
        .and_then(|s| s.say_door(&daimon_engine_flag::ConversationKey::new("1:1"), &at))
        .unwrap();
    let client = served.client();
    let about = client.descriptor().await.unwrap();
    assert!(about.operations.contains_key(operation::ORIGINAL_SUBMIT));
    let list = client.conversations().await.unwrap().sessions;
    let to: Vec<_> = list
        .iter()
        .map(|c| (c.is_entry, c.destination.is_some()))
        .collect();
    assert_eq!(to, [(true, true), (false, true)]);

    let bytes = b"abc".to_vec();
    let digest = daimon_core::files::digest_of(bytes.as_slice()).unwrap().0;
    let file = OriginalFile {
        file_id: id.into(),
        sha256: digest.trim_start_matches("sha256:").into(),
        name: "a b.txt".into(),
        mime: "text/plain".into(),
        size: 3,
        spoken: false,
    };
    client.upload(&file, bytes).await.unwrap();
    let binding = client.originals().await.unwrap().binding;
    let more = json!({"files": [file]}).as_object().unwrap().clone();
    let original = OriginalSubmit {
        binding,
        id: OriginalId(id.into()),
        text: "Hola".into(),
        client: None,
        given_ago_ms: None,
        more,
    };
    // nobody is there: it was not given, and the app knows it
    let no = client.submit(&original, Press::new()).await;
    assert!(matches!(no, Err(Error::AttemptRefused(_))), "{no:?}");
    let listen = std::os::unix::net::UnixListener::bind(&at).unwrap();
    let entry = std::thread::spawn(move || {
        for answer in [json!({"submitted": id}), json!({"unsure": true})] {
            let (to, _) = listen.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&to).read_line(&mut line).unwrap();
            let said: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(said["submit"]["text"], "Hola");
            assert_eq!(said["submit"]["files"][0]["name"], "a b.txt");
            assert!(said["submit"]["given_ago_ms"].is_u64());
            writeln!(&to, "{answer}").unwrap();
        }
    });
    let yes = client.submit(&original, Press::new()).await.unwrap();
    assert!(matches!(yes, OriginalSubmitted::Journaled(_)), "{yes:?}");
    let doubt = client.submit(&original, Press::new()).await;
    assert!(matches!(doubt, Err(Error::Unconfirmed(_))), "{doubt:?}");
    entry.join().unwrap();
    // it does not know whether it arrived, and asks
    let named = OriginalId(id.into());
    assert!(matches!(
        client.receipt(&named).await,
        Err(daimon_client::Error::NotKnown(_))
    ));
    let item = json!({"text": "Hola", "author": "100"});
    let it = daimon_engine_flag::Giving {
        dedup: &daimon_engine_flag::identity(id),
        gave: daimon_engine_flag::Gave {
            person: "100",
            to: "1:1",
            chosen: None,
            text: "Hola",
            typed: None,
            recording: None,
            files: &[],
        },
        way: daimon_engine_flag::Way::Words,
        item: &item,
        refused: None,
    };
    let releases = crate::releases::installed(served.dir.path(), &[("core-b", true)]);
    daimon_engine_flag::FlagStore::open(&served.dir.path().join("flag.sqlite"))
        .and_then(|mut s| s.give(it, &releases, 1))
        .unwrap();
    let receipt = client.receipt(&named).await.unwrap();
    assert_eq!(
        (receipt.phase.as_str(), receipt.text.as_str()),
        ("journaled", "Hola")
    );

    // without the token that goes with each thing that is given
    let held = json!({"origin": "https://h.example", "prefix": "", "expires": 0,
        "authorization": format!("Companion {SECRET}"), "csrf": "other"});
    let other = Client::at(&served.at, serde_json::from_value(held).unwrap()).unwrap();
    let no = other.submit(&original, Press::new()).await;
    assert!(
        matches!(no, Err(Error::Denied(_) | Error::AccessEnded(_))),
        "{no:?}"
    );
}

/// What the person puts away leaves the list, and the index is not written for
/// it. What is said there later brings it back.
#[tokio::test]
async fn a_conversation_is_put_away_and_comes_back() {
    let mut served = Served::that(&[1], true).await;
    let mut one = general();
    served.index.knows(&one).unwrap();
    let main = one.topic.clone().unwrap();
    for id in ["1:2", "1:3"] {
        (one.id, one.topic) = (id.into(), Some(format!("t{id}")));
        served.index.knows(&one).unwrap();
    }
    let client = served.client();
    let named = |topic: &str| daimon_client::v1::Topic(topic.to_owned());
    let (two, three) = (named("t1:2"), named("t1:3"));
    // with no store there is nowhere to write it
    assert!(client.archive(&two, true).await.is_err());
    let flag = served.dir.path().join("flag.sqlite");
    assert!(!flag.exists());
    drop(daimon_engine_flag::FlagStore::open(&flag).unwrap());
    let both = || async {
        let ids = |all: daimon_client::v1::Conversations| {
            let mut ids: Vec<_> = all.sessions.into_iter().map(|c| c.id.0).collect();
            ids.sort();
            ids
        };
        let (list, away) = (client.conversations().await, client.archived().await);
        (ids(list.unwrap()), ids(away.unwrap()))
    };
    let list = |ids: &[&str]| {
        let mut all: Vec<_> = ids.iter().map(|id| (*id).to_owned()).collect();
        all.sort();
        all
    };
    for topic in [&two, &two, &three] {
        client.archive(topic, true).await.unwrap();
    }
    assert_eq!(both().await, (list(&[&main]), list(&["t1:2", "t1:3"])));
    client.archive(&three, false).await.unwrap();
    assert_eq!(both().await, (list(&[&main, "t1:3"]), list(&["t1:2"])));
    let later = daimon_stream::Line {
        seq: 50,
        at: "2999-01-01T00:00:00Z".into(),
        kind: "original".into(),
        shown: Some("1:2".into()),
        words: Some(daimon_stream::Words {
            core: "1:2".into(),
            doc: "original",
            id: "o".into(),
            part: None,
        }),
        links: json!({"role": "human"}).to_string(),
        ..line(50)
    };
    served.index.put(&[later]).unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(both().await, (list(&[&main, "t1:2", "t1:3"]), list(&[])));
    for topic in [named(&main), named("other")] {
        assert!(client.archive(&topic, true).await.is_err(), "{topic:?}");
    }
}

#[tokio::test]
async fn a_door_that_only_reads_takes_nothing() {
    let served = Served::new(&[1]).await;
    let client = served.client();
    let about = client.descriptor().await.unwrap();
    assert!(!about.operations.contains_key(operation::ORIGINAL_SUBMIT));
    let file = daimon_client::v1::OriginalFile {
        file_id: "0190aaaa-0000-4000-8000-000000000001".into(),
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        name: "a".into(),
        mime: "text/plain".into(),
        size: 0,
        spoken: false,
    };
    assert!(client.upload(&file, Vec::new()).await.is_err());
}

fn sh(script: &str) -> Vec<String> {
    ["sh", "-c", script, "sh"].map(str::to_owned).to_vec()
}

/// As an app of today hears an answer: part by part, and with another voice
/// only if the person says so.
#[tokio::test]
async fn an_app_of_today_hears_what_was_said_to_its_person() {
    use daimon_client::Error;
    let mut served = Served::with(&[], false, |dir| {
        // It reads what it is asked with the voice whose file has a sound.
        let script = format!(
            "cat > {0}/asked; d=$(sha256sum \"$3\" | cut -c1-64) && printf \
             '{{\"audio_path\":\"%s\",\"audio_sha256\":\"%s\",\"provider\":\"own\",\"next_offset\":4}}' \"$3\" $d",
            dir.display()
        );
        let voices = ["local", "openai"].map(|v| (v.to_owned(), dir.join(v)));
        std::fs::write(dir.join("openai"), "sound").unwrap();
        let reads = Reads {
            command: sh(&script),
            voices: voices.into_iter().collect(),
            voice: "local".into(),
            timeout_seconds: 20,
            more: Voices::default(),
        };
        Some(reads)
    })
    .await;
    served.says(1, "answer", "¿Qué tal?");
    served.says(2, "notice", "Aviso");
    let client = served.client();
    let about = client.descriptor().await.unwrap();
    assert!(about.operations.contains_key(operation::SPEECH_READ));
    // the usual voice has no sound here: it fails, and the other is offered
    let no = client.listen(1, "¿Qué tal?", 0, None).await;
    assert!(
        matches!(&no, Err(Error::NoVoice { backup, .. }) if backup == "openai"),
        "{no:?}"
    );
    let part = client.listen(1, "¿Qué tal?", 2, Some("openai")).await;
    let part = part.unwrap();
    assert_eq!((part.audio.as_slice(), part.next), (&b"sound"[..], Some(4)));
    assert_eq!(part.voice.as_deref(), Some("own"));
    let asked = std::fs::read(served.dir.path().join("asked")).unwrap();
    let asked: Value = serde_json::from_slice(&asked).unwrap();
    assert_eq!(
        asked,
        json!({"scope": "stream:1", "text": "¿Qué tal?", "offset": 2})
    );
    // what is not dialogue, what changed, what ended, and who nobody knows
    for (seq, whole, offset, voice) in [
        (2, "Aviso", 0, "openai"),
        (1, "Otra", 0, "openai"),
        (1, "¿Qué tal?", 9, "openai"),
        (1, "¿Qué tal?", 0, "gemini"),
        (3, "", 0, "openai"),
    ] {
        let no = client.listen(seq, whole, offset, Some(voice)).await;
        assert!(
            no.is_err() && !matches!(no, Err(Error::NoVoice { .. })),
            "{seq} {no:?}"
        );
    }
}

/// The person hears them, chooses one, and it reads from then on, also after the
/// door began again. Where there is one alone, nothing is offered.
#[tokio::test]
async fn the_person_chooses_the_voice_and_it_reads_from_then_on() {
    use daimon_client::Error;
    let offers = [
        operation::VOICE_LIST,
        operation::VOICE_SAMPLE,
        operation::VOICE_CHOOSE,
    ];
    for alone in [false, true] {
        let (dir, mut index, mut config) = one(&[], false, |dir| {
            // it says with what voice it read what
            let script = format!(
                "cat > {0}/asked; d=$(sha256sum \"$3\" | cut -c1-64) && printf \
                 '{{\"audio_path\":\"%s\",\"audio_sha256\":\"%s\",\"provider\":\"own\",\"next_offset\":null}}' \"$3\" $d",
                dir.display()
            );
            let all = if alone {
                &["cedar"][..]
            } else {
                &["cedar", "coral"]
            };
            let voices = all.iter().map(|v| {
                let made = dir.join(v);
                std::fs::write(&made, v).unwrap();
                ((*v).to_owned(), made)
            });
            let labels = all.iter().map(|v| ((*v).to_owned(), format!("The {v}")));
            Some(Reads {
                command: sh(&script),
                voices: voices.collect(),
                voice: "cedar".into(),
                timeout_seconds: 20,
                more: Voices {
                    route: None,
                    sample: Some("Así sueno".into()),
                    labels: labels.collect(),
                },
            })
        });
        config.state = Some(dir.path().join("state"));
        std::fs::create_dir(dir.path().join("state")).unwrap();
        index.knows(&general()).unwrap();
        let begins = || async {
            let (app, follows, _) = app(config.clone()).unwrap();
            let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = format!("http://{}", listen.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listen, app).await });
            (at, follows)
        };
        let (at, follows) = begins().await;
        let mut served = Served {
            dir,
            index,
            at,
            follows,
        };
        served.says(1, "answer", "¿Qué tal?");
        let client = served.client();
        let about = client.descriptor().await.unwrap();
        for offer in offers {
            assert_eq!(about.operations.contains_key(offer), !alone, "{offer}");
        }
        if alone {
            continue;
        }
        let all = client.voices().await.unwrap();
        assert_eq!((all.voice.as_str(), all.chosen_at), ("cedar", None));
        let names: Vec<_> = (all
            .voices
            .iter()
            .map(|v| (v.name.as_str(), v.label.as_str())))
        .collect();
        assert_eq!(names, [("cedar", "The cedar"), ("coral", "The coral")]);
        // to hear one chooses nothing
        assert_eq!(client.voice_sample("coral").await.unwrap(), b"coral");
        let asked = std::fs::read(served.dir.path().join("asked")).unwrap();
        let asked: Value = serde_json::from_slice(&asked).unwrap();
        assert_eq!(
            asked,
            json!({"scope": "voice:sample", "text": "Así sueno", "offset": 0})
        );
        let heard = client.listen(1, "¿Qué tal?", 0, None).await.unwrap();
        assert_eq!(heard.audio, b"cedar");
        let now = client.choose_voice("coral").await.unwrap();
        assert!(now.voice == "coral" && now.chosen_at.is_some(), "{now:?}");
        for no in [
            client.choose_voice("gone").await.err(),
            client.voice_sample("gone").await.err(),
        ] {
            assert!(
                matches!(no, Some(Error::Refused(_) | Error::AttemptRefused(_))),
                "{no:?}"
            );
        }
        // it is of the home: the door that begins again has it
        let (at, _) = begins().await;
        served.at = at;
        let client = served.client();
        assert_eq!(client.voices().await.unwrap(), now);
        let heard = client.listen(1, "¿Qué tal?", 0, None).await.unwrap();
        assert_eq!(heard.audio, b"coral");
        let said = crate::voice(&config).unwrap();
        assert_eq!(
            (&said["voice"], &said["chosen"]["by"]),
            (&"coral".into(), &"A phone".into())
        );
        // where their choice cannot be read, no other one reads by itself
        let kept = served.dir.path().join("state/voice.json");
        std::fs::write(&kept, "not it").unwrap();
        let no = client.listen(1, "¿Qué tal?", 0, None).await;
        assert!(matches!(no, Err(Error::Unavailable(_))), "{no:?}");
        let asked = client.listen(1, "¿Qué tal?", 0, Some("cedar")).await;
        assert_eq!(asked.unwrap().audio, b"cedar");
    }
}

/// What an entry is given once, and what it answers.
fn takes(listen: &std::os::unix::net::UnixListener, answer: &Value) -> Value {
    use std::io::{BufRead as _, Write as _};
    let (to, _) = listen.accept().unwrap();
    let mut line = String::new();
    std::io::BufReader::new(&to).read_line(&mut line).unwrap();
    writeln!(&to, "{answer}").unwrap();
    serde_json::from_str::<Value>(&line).unwrap()["submit"].take()
}

const SOUND: &[u8] = b"RIFF and what follows";

/// A recording is the original: it is given at once, as it is, and who takes it
/// writes it down. Said again, it is asked there, which has one of each.
#[tokio::test]
async fn an_app_of_today_speaks_and_its_recording_is_the_original() {
    use daimon_client::Error;
    use daimon_client::v1::{OriginalSubmitted, VoiceOriginal};
    let id = "0190aaaa-0000-4000-8000-000000000002";
    let mut served = Served::that(&[1], true).await;
    let listen = served.entry();
    let client = served.client();
    let about = client.descriptor().await.unwrap();
    assert!(about.operations.contains_key(operation::VOICE_SUBMIT));
    let voice = VoiceOriginal {
        binding: client.originals().await.unwrap().binding,
        id: OriginalId(id.into()),
        media_type: "audio/wav".into(),
        reply: None,
    };
    let entry = std::thread::spawn(move || {
        let other = json!({"refused": "another one has this identity"});
        [
            takes(&listen, &json!({"submitted": id})),
            takes(&listen, &json!({"submitted": id})),
            takes(&listen, &other),
        ]
    });
    for _ in 0..2 {
        let yes = client.speak(&voice, SOUND.to_vec(), Press::new()).await;
        assert!(
            matches!(yes, Ok(OriginalSubmitted::Journaled(_))),
            "{yes:?}"
        );
    }
    let no = client.speak(&voice, b"other".to_vec(), Press::new()).await;
    assert!(matches!(no, Err(Error::AttemptRefused(_))), "{no:?}");
    let [one, again, other] = entry.join().unwrap();
    let recording =
        json!({"name": "voice.wav", "media_type": "audio/wav", "sha256": sha256(SOUND)});
    assert_eq!((&one["text"], &one["recording"]), (&"".into(), &recording));
    assert_eq!(one["recording"], again["recording"]);
    assert_ne!(one["recording"], other["recording"]);
    assert!(one["given_ago_ms"].is_u64());
    // the entry finds it where it is said to be
    let store = served.dir.path().join("flag.sqlite");
    let kept = daimon_engine_flag::read_gateway_file(&store, &sha256(SOUND), 1 << 20);
    assert_eq!(kept.unwrap(), SOUND);
}

/// One header of the two names nothing, and is not taken for none: what was for
/// another conversation would go to the general one.
#[tokio::test]
async fn a_recording_that_names_half_a_conversation_is_not_given() {
    let mut served = Served::that(&[1], true).await;
    let _listen = served.entry();
    let (_, page) = served.raw("/originals", &[], None).await;
    let (binding, digest) = (page["binding"].as_str().unwrap(), sha256(SOUND));
    let says = [
        ("content-type", "audio/wav"),
        ("x-input-id", "0190aaaa-0000-4000-8000-000000000004"),
        ("x-input-binding", binding),
        ("x-audio-sha256", digest.as_str()),
    ];
    for half in [("x-reply-source", "session:t1"), ("x-reply-revision", "r")] {
        let says: Vec<_> = says.iter().copied().chain([half]).collect();
        let (code, said) = served.raw("/voice", &says, Some(SOUND)).await;
        assert_eq!(code, 400, "{half:?} {said}");
    }
}

/// What the person may not do any more, their apps do not either, with the same
/// device and at once.
#[tokio::test]
async fn an_app_loses_what_its_person_loses_and_has_it_again() {
    let (dir, mut index, mut config) = one(&[1], true, |_| None);
    index.knows(&general()).unwrap();
    config.alerts = Some(dir.path().join("person.json"));
    let (app, follows, _) = app(config).unwrap();
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listen.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listen, app).await });
    let served = Served {
        dir,
        index,
        at,
        follows,
    };
    let (alerts, topics) = (operation::ALERT_LIST, operation::TOPIC_LIST);
    let file = format!("/stream/1/files/{}", "a".repeat(64));
    for (gives, lacks) in [
        (&ALL[..], &[][..]),
        (
            &["enabled"],
            &[
                alerts,
                topics,
                operation::TOPIC_ARCHIVE,
                operation::FILE_READ,
            ],
        ),
        (
            &["enabled", "workspace_access", "artifact_access"],
            &[alerts],
        ),
        (&ALL, &[]),
    ] {
        says(served.dir.path(), gives, true);
        let (code, about) = served.raw("", &[], None).await;
        assert_eq!(code, 200);
        let has = |name: &str| about["operations"].get(name).is_some();
        for name in [
            alerts,
            topics,
            operation::TOPIC_ARCHIVE,
            operation::FILE_READ,
        ] {
            assert_eq!(has(name), !lacks.contains(&name), "{name} {gives:?}");
        }
        assert!(has(operation::STREAM_EVENTS) && has(operation::ORIGINAL_SUBMIT));
        let code = async |path: &str| served.raw(path, &[], None).await.0;
        let no = |name: &str| lacks.contains(&name);
        assert_eq!(code("/alerts").await == 403, no(alerts), "{gives:?}");
        assert_eq!(code("/topics").await == 403, no(topics), "{gives:?}");
        assert_eq!(
            code(&file).await == 403,
            no(operation::FILE_READ),
            "{gives:?}"
        );
        let away = served.raw("/topics/none/archive", &[], Some(b"{\"archived\": true}"));
        assert_eq!(
            away.await.0 == 403,
            no(operation::TOPIC_ARCHIVE),
            "{gives:?}"
        );
        assert_eq!(code("/stream").await, 200);
    }
    // one who is not let in any more has nothing, and writes nothing
    says(served.dir.path(), &ALL, false);
    for (path, body) in [
        ("", None),
        ("/stream", None),
        ("/originals", Some(&b"{}"[..])),
    ] {
        assert_eq!(served.raw(path, &[], body).await.0, 401, "{path}");
    }
}

/// Each path, and what is asked with it: one that is added is added here too
/// (`every_path_is_in_the_table`).
fn paths(binding: &str, chosen: &Value) -> Vec<(Act, &'static str, String, Option<Value>)> {
    let id = |n: u8| format!("0190aaaa-0000-4000-8000-0000000001{n:02}");
    let text = |n: u8, reply: Option<&Value>| {
        let mut it = json!({"binding": binding, "id": id(n), "text": "Hola", "given_ago_ms": 1});
        if let Some(reply) = reply {
            it["reply"] = reply.clone();
        }
        Some(it)
    };
    let voice = |n: u8, reply: Option<&Value>| {
        let mut it = json!({"content-type": "audio/wav", "x-input-id": id(n),
            "x-input-binding": binding, "x-audio-sha256": sha256(SOUND)});
        if let Some(reply) = reply {
            it["x-reply-source"] = reply["source"].clone();
            it["x-reply-revision"] = reply["revision"].clone();
        }
        Some(json!({ "says": it }))
    };
    let file = json!({"file_id": id(9), "sha256": sha256(SOUND), "name": "a", "mime": "audio/wav",
        "size": SOUND.len()});
    let aloud = json!({"source": "stream:1", "revision": sha256("Hola"), "offset": 0});
    let gone = id(8);
    vec![
        (Act::See, "", String::new(), None),
        (Act::See, "/stream", "/stream".into(), None),
        (
            Act::See,
            "/stream/{seq}/text",
            "/stream/1/text".into(),
            None,
        ),
        (
            Act::OpenFile,
            "/stream/{seq}/files/{sha256}",
            format!("/stream/1/files/{}", "a".repeat(64)),
            None,
        ),
        (Act::SeeTopics, "/topics", "/topics".into(), None),
        (
            Act::Archive,
            "/topics/{topic}/archive",
            "/topics/t2/archive".into(),
            Some(json!({"archived": true})),
        ),
        (Act::See, "/originals", "/originals".into(), None),
        (
            Act::See,
            "/originals/{original}",
            format!("/originals/{gone}"),
            None,
        ),
        (Act::Write, "/originals", "/originals".into(), text(1, None)),
        (
            Act::WriteTo,
            "/originals",
            "/originals".into(),
            text(2, Some(chosen)),
        ),
        (Act::Write, "/voice", "/voice".into(), voice(3, None)),
        (
            Act::WriteTo,
            "/voice",
            "/voice".into(),
            voice(4, Some(chosen)),
        ),
        (
            Act::Attach,
            "/files",
            "/files".into(),
            Some(json!({"says": {"x-file-reference": file.to_string().replace('"', "%22")}})),
        ),
        (Act::Listen, "/speech", "/speech".into(), Some(aloud)),
        (Act::See, "/speech/voices", "/speech/voices".into(), None),
        (
            Act::Listen,
            "/speech/voices/sample",
            "/speech/voices/sample".into(),
            Some(json!({"voice": "local"})),
        ),
        (
            Act::Listen,
            "/speech/voice",
            "/speech/voice".into(),
            Some(json!({"voice": "local"})),
        ),
        (
            Act::Write,
            "/live",
            "/live".into(),
            Some(json!({"id": id(7), "boot": "b", "revision": 1,
                "state": {"kind": "dictating", "opened_ago_ms": 5}})),
        ),
        (Act::SeeAlerts, "/alerts", "/alerts".into(), None),
        (Act::See, "/changes", "/changes".into(), None),
    ]
}

/// Those of the apps, as they are served.
#[test]
fn every_path_is_in_the_table() {
    let source = include_str!("../../src/serve.rs");
    let served = source.split("\"/api/gateway/v1").skip(1);
    let served: std::collections::BTreeSet<_> = (served.filter_map(|s| s.split_once('"')))
        .map(|(path, _)| path)
        .filter(|path| !path.starts_with("/devices"))
        .collect();
    let table = paths("b", &json!({}));
    let table: std::collections::BTreeSet<_> = table.iter().map(|(_, path, ..)| *path).collect();
    assert_eq!(served, table);
    let acts = paths("b", &json!({}));
    for act in ACTS {
        assert!(acts.iter().any(|(its, ..)| *its == act), "{act:?}");
    }
}

/// Each path with each permission taken away, one by one and with the same
/// device: what it takes is refused, leaves nothing behind and is not announced;
/// the rest goes on. With who the person is changed in any part, none answers.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn each_path_does_what_the_person_may_now_and_no_more() {
    let (dir, mut index, mut config) = one(&[], true, |dir| {
        let script = "cat > /dev/null; printf sound > \"$3\"; d=$(sha256sum \"$3\" | cut -c1-64) && printf \
             '{\"audio_path\":\"%s\",\"audio_sha256\":\"%s\",\"provider\":\"own\",\"next_offset\":null}' \"$3\" $d";
        Some(Reads {
            command: sh(script),
            voices: [("local".to_owned(), dir.join("local"))].into(),
            voice: "local".into(),
            timeout_seconds: 20,
            more: Voices::default(),
        })
    });
    index.knows(&general()).unwrap();
    let other = daimon_stream::Conversation {
        id: "1:2".into(),
        topic: Some("t2".into()),
        name: "Two".into(),
        ..general()
    };
    index.knows(&other).unwrap();
    config.alerts = Some(dir.path().join("person.json"));
    let binding = give::binding(&config).0;
    let (app, follows, _) = app(config).unwrap();
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listen.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listen, app).await });
    let mut served = Served {
        dir,
        index,
        at,
        follows,
    };
    let entry = served.entry();
    served.says(1, "answer", "Hola");
    served.index.knows(&other).unwrap();
    let taken = Arc::new(Mutex::new(Vec::new()));
    let tells = taken.clone();
    std::thread::spawn(move || {
        use std::io::{BufRead as _, Write as _};
        for to in entry.incoming() {
            let Ok(to) = to else { return };
            let mut line = String::new();
            std::io::BufReader::new(&to).read_line(&mut line).unwrap();
            let it: Value = serde_json::from_str(&line).unwrap();
            let id = it["submit"]["id"].clone();
            tells.lock().unwrap().push(id.clone());
            writeln!(&to, "{}", json!({ "submitted": id })).unwrap();
        }
    });
    let kept = served.dir.path().join("flag.sqlite");
    let kept = daimon_engine_flag::gateway_files(&kept);
    let chosen = json!(give::destination(&other));
    let asks = async |path: &str, body: Option<&Value>| {
        let Some(body) = body else {
            let all = served.raw(path, &[], None);
            // the news do not end
            let all = tokio::time::timeout(Duration::from_secs(1), all);
            return all.await.map_or(200, |(code, _)| code);
        };
        let Some(says) = body["says"].as_object() else {
            return served
                .raw(path, &[], Some(body.to_string().as_bytes()))
                .await
                .0;
        };
        let says: Vec<_> = (says.iter())
            .map(|(n, v)| (n.as_str(), v.as_str().unwrap()))
            .collect();
        served.raw(path, &says, Some(SOUND)).await.0
    };
    let home = served.dir.path().to_owned();
    for lost in [None, Some(ALL[1]), Some(ALL[2]), Some(ALL[3])] {
        let gives: Vec<_> = ALL.into_iter().filter(|g| Some(*g) != lost).collect();
        says(&home, &gives, true);
        let (_, about) = served.raw("", &[], None).await;
        for (act, _, path, body) in paths(&binding, &chosen) {
            let _ = std::fs::remove_dir_all(&kept);
            taken.lock().unwrap().clear();
            let code = asks(&path, body.as_ref()).await;
            let may = needs(act).is_none_or(|needs| Some(needs) != lost);
            assert_eq!(code == 403, !may, "{act:?} {path} without {lost:?}: {code}");
            assert!(![401, 503].contains(&code), "{act:?} {path} {code}");
            if !may {
                assert!(!kept.exists(), "{act:?} {path} left something");
                assert!(taken.lock().unwrap().is_empty(), "{act:?} {path}");
            }
            // what is so now is given to no conversation
            if matches!(act, Act::Write | Act::WriteTo) && path != "/live" {
                assert_eq!(
                    taken.lock().unwrap().len(),
                    usize::from(may),
                    "{act:?} {path}"
                );
            }
        }
        // what is announced is what may be done
        let told = about["operations"].as_object().unwrap();
        for name in told.keys() {
            let needs = needs(Act::of(name));
            assert!(
                needs.is_none_or(|needs| Some(needs) != lost),
                "{name} without {lost:?}"
            );
        }
        assert!(told.contains_key(operation::ORIGINAL_SUBMIT));
    }
    let settings = says(&home, &ALL, true).0;
    let was = std::fs::read_to_string(&settings).unwrap();
    for (from, to) in [
        ("home_origin = \"https://h", "home_origin = \"https://other"),
        ("\"/x\"", "\"/y\""),
        ("\"app\"", "\"other\""),
        ("human:1", "human:2"),
        ("enabled = true", "enabled = false"),
    ] {
        assert!(was.contains(from));
        std::fs::write(&settings, was.replace(from, to)).unwrap();
        for (_, _, path, body) in paths(&binding, &chosen) {
            let _ = std::fs::remove_dir_all(&kept);
            taken.lock().unwrap().clear();
            assert_eq!(asks(&path, body.as_ref()).await, 401, "{from} {path}");
            assert!(!kept.exists() && taken.lock().unwrap().is_empty());
        }
    }
    std::fs::write(&settings, was).unwrap();
    assert_eq!(asks("/stream", None).await, 200);
}

/// What was begun while they might, and is done when they may not any more, goes
/// to nobody.
#[tokio::test]
async fn what_is_read_aloud_is_not_handed_over_once_it_may_not_be() {
    let mut served = Served::with(&[], false, |dir| {
        let script = format!(
            "cat > /dev/null; cd {}; : > begun; while [ ! -e go ]; do sleep 0.05; done; \
             printf sound > \"$3\"; d=$(sha256sum \"$3\" | cut -c1-64) && printf \
             '{{\"audio_path\":\"%s\",\"audio_sha256\":\"%s\",\"provider\":\"own\",\"next_offset\":null}}' \"$3\" $d",
            dir.display()
        );
        Some(Reads {
            command: sh(&script),
            voices: [("local".to_owned(), dir.join("local"))].into(),
            voice: "local".into(),
            timeout_seconds: 60,
            more: Voices::default(),
        })
    })
    .await;
    served.says(1, "answer", "Hola");
    let dir = served.dir.path().to_owned();
    let aloud = json!({"source": "stream:1", "revision": sha256("Hola"), "offset": 0});
    for (gives, code) in [(&ALL[..], 200), (&["enabled"], 403)] {
        for name in ["begun", "go"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
        says(&dir, &ALL, true);
        let body = aloud.to_string();
        let asks = served.raw("/speech", &[], Some(body.as_bytes()));
        let loses = async {
            while !dir.join("begun").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            says(&dir, gives, true);
            std::fs::write(dir.join("go"), "").unwrap();
        };
        let ((said, _), ()) = tokio::join!(asks, loses);
        assert_eq!(said, code, "{gives:?}");
    }
}

/// An app that heard no answer says it again at once, and so do others with the
/// same sound: each one is told the same of the same, and its bytes are whole.
#[tokio::test]
async fn the_same_recording_many_times_at_once_is_kept_whole() {
    let mut served = Served::that(&[1], true).await;
    let entry = served.entry();
    std::thread::spawn(move || {
        use std::io::{BufRead as _, Write as _};
        for to in entry.incoming() {
            let Ok(to) = to else { return };
            let mut line = String::new();
            std::io::BufReader::new(&to).read_line(&mut line).unwrap();
            let it: Value = serde_json::from_str(&line).unwrap();
            let said = json!({"submitted": it["submit"]["id"]});
            writeln!(&to, "{said}").unwrap();
        }
    });
    let (_, page) = served.raw("/originals", &[], None).await;
    let binding = page["binding"].as_str().unwrap();
    let store = served.dir.path().join("flag.sqlite");
    for round in 0..6_u8 {
        let sound: Vec<u8> = (0..400_000_u32).map(|n| (n % 251) as u8 ^ round).collect();
        let digest = sha256(&sound);
        let ids: Vec<_> = (0..12)
            .map(|n| {
                // half of them are the same one
                let its = if n % 2 == 0 { 0 } else { n };
                format!("0190aaaa-0000-4000-80{round:02}-0000000000{its:02}")
            })
            .collect();
        let mut all = tokio::task::JoinSet::new();
        for id in ids {
            let (at, binding) = (served.at.clone(), binding.to_owned());
            let (sound, digest) = (sound.clone(), digest.clone());
            all.spawn(async move {
                let says = [
                    ("content-type", "audio/wav"),
                    ("x-input-id", id.as_str()),
                    ("x-input-binding", binding.as_str()),
                    ("x-audio-sha256", digest.as_str()),
                    ("x-given-ago-ms", "1"),
                ];
                raw(&at, "/voice", &says, Some(&sound)).await
            });
        }
        for (code, said) in all.join_all().await {
            assert_eq!((code, &said["phase"]), (200, &json!("journaled")), "{said}");
        }
        let kept = daimon_engine_flag::read_gateway_file(&store, &digest, 1 << 20);
        assert_eq!(kept.unwrap(), sound);
        let folder = daimon_engine_flag::gateway_files(&store);
        let there = std::fs::read_dir(folder).unwrap().count();
        assert_eq!(there, usize::from(round) + 1, "a part was left behind");
    }
}

/// Another version is in use, or the unit ends, with something in hand and the
/// app gone: it is done, and then the door ends.
#[tokio::test]
async fn a_door_that_ends_ends_what_it_took() {
    let (mut served, end) = Served::ends(&[], |dir| {
        let script = format!(
            "cat > /dev/null; cd {}; : > begun; while [ ! -e go ]; do sleep 0.05; done; : > ended",
            dir.display()
        );
        Some(Reads {
            command: sh(&script),
            voices: [("local".to_owned(), dir.join("local"))].into(),
            voice: "local".into(),
            timeout_seconds: 60,
            more: Voices::default(),
        })
    })
    .await;
    let listen = served.entry();
    served.says(1, "answer", "Hola");
    let (_, page) = served.raw("/originals", &[], None).await;
    let original = json!({"binding": page["binding"], "text": "Hola", "given_ago_ms": 1,
        "id": "0190aaaa-0000-4000-8000-000000000005"});
    let aloud = json!({"source": "stream:1", "revision": sha256("Hola"), "offset": 0});
    let dir = served.dir.path().to_owned();
    // the two are asked for, and who asked goes away once each one began
    let (begun, begins) = tokio::sync::oneshot::channel();
    let (go, goes) = std::sync::mpsc::channel::<()>();
    let entry = std::thread::spawn(move || {
        use std::io::{BufRead as _, Write as _};
        let (to, _) = listen.accept().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(&to).read_line(&mut line).unwrap();
        begun.send(()).unwrap();
        goes.recv().unwrap();
        writeln!(&to, "{}", json!({"submitted": "x"}))
    });
    let (original, aloud) = (original.to_string(), aloud.to_string());
    let gone = async {
        begins.await.unwrap();
        while !dir.join("begun").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        (said, _) = async { tokio::join!(
            served.raw("/originals", &[], Some(original.as_bytes())),
            served.raw("/speech", &[], Some(aloud.as_bytes())),
        ) } => panic!("{said:?}"),
        done = tokio::time::timeout(Duration::from_secs(20), gone) => done.unwrap(),
    }
    end.send(()).unwrap();
    let still = Duration::from_millis(500);
    tokio::time::sleep(still).await;
    assert!(!served.follows.is_finished(), "nothing was waited for");
    // one alone is waited for too
    go.send(()).unwrap();
    entry
        .join()
        .unwrap()
        .expect("its entry is heard to the end");
    tokio::time::sleep(still).await;
    assert!(
        !served.follows.is_finished(),
        "the voice was not waited for"
    );
    std::fs::write(dir.join("go"), "").unwrap();
    let ends = async {
        while !served.follows.is_finished() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), ends)
        .await
        .unwrap();
    assert!(dir.join("ended").exists());
}
