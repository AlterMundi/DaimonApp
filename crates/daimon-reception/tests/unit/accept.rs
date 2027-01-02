use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use daimon_client::{Asking, Client, Decision};

use super::*;
use crate::Config;
use crate::permits::tests::{ALL, says_at};

const BY: Operator<'_> = Operator {
    operator: "human:telegram:1",
    said: Some("Nicolás, by CompAII"),
};
const SESSION: &str = "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh";

/// A Home that knows one session, and the door of the person that it is of.
struct Home {
    config: Config,
    dir: tempfile::TempDir,
    at: String,
    follows: tokio::task::JoinHandle<()>,
}

impl Drop for Home {
    fn drop(&mut self) {
        self.follows.abort();
    }
}

async fn serves(app: Router) -> String {
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listen.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listen, app).await });
    at
}

async fn identity(State(says): State<Arc<Value>>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let cookie = format!("__Host-home={SESSION}");
    if headers.get("cookie").is_some_and(|c| *c == *cookie) {
        (StatusCode::OK, Json((*says).clone()))
    } else {
        let no = json!({"detail": "human_browser_required"});
        (StatusCode::UNAUTHORIZED, Json(no))
    }
}

impl Home {
    async fn of(human: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        drop(daimon_stream::Index::open(&dir.path().join("i.sqlite"), "100").unwrap());
        let folder = dir.path().join("grants");
        std::fs::create_dir(&folder).unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        // The address is of the door, so that the client of today can ask at it.
        let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listen.local_addr().unwrap());
        let says = json!({"contract": "dm.home-session/v1", "origin": origin,
            "expires": now() + 600, "actor": {"kind": "human", "ref": human}});
        let home = Router::new().route("/access/identity", get(identity));
        let config = Config {
            person: "100".into(),
            index: dir.path().join("i.sqlite"),
            main: None,
            listen: None,
            devices: Some(Grants {
                folder,
                settings: says_at(&origin, dir.path(), &ALL, true),
            }),
            accepts: Some(Accepts {
                entry: "/i/".into(),
                identity: Some(serves(home.with_state(Arc::new(says))).await),
            }),
            files: None,
            alerts: None,
            reads: None,
            state: Some(state),
            sounds: None,
        };
        let kept = config.clone();
        let (app, follows, _) = crate::serve::app(config).unwrap();
        // As the one in front of it has it: at a path of the Home.
        let app = Router::new().nest("/i", app);
        tokio::spawn(async move { axum::serve(listen, app).await });
        Self {
            config: kept,
            dir,
            at: origin,
            follows,
        }
    }

    /// What a browser with this session gets.
    async fn browser(
        &self,
        session: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let http = reqwest::Client::new();
        let url = format!("{}/i/{path}", self.at);
        let mut ask = match body {
            Some(body) => http.post(url).body(body.to_string()),
            None => http.get(url),
        };
        ask = ask.header("cookie", format!("a=b; __Host-home={session}"));
        ask = ask.header("origin", &self.at);
        if let Some(token) = token {
            ask = ask.header("x-dashboard-csrf", token);
        }
        let answer = ask.send().await.unwrap();
        let code = answer.status().as_u16();
        let body = answer.bytes().await.unwrap();
        (code, serde_json::from_slice(&body).unwrap_or_default())
    }

    async fn token(&self) -> String {
        let (code, said) = self
            .browser(SESSION, "api/interaction/access", None, None)
            .await;
        assert_eq!(code, 200, "{said}");
        said["csrf"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn an_app_of_today_is_accepted_by_its_person_and_taken_back() {
    let home = Home::of("human:1").await;
    let asking = Asking::new(&format!("{}/i", home.at)).unwrap();
    let page = asking.ask("A phone", "phone").await.unwrap();
    let name = page.split_once("pair?device=").unwrap().1.to_owned();
    assert!(matches!(
        asking.decision().await.unwrap(),
        Decision::Waiting
    ));
    let (code, _) = home.browser(SESSION, "pair", None, None).await;
    assert_eq!(code, 200);
    let token = home.token().await;
    let waits = format!("api/gateway/v1/devices/waiting/{name}");
    let (_, seen) = home.browser(SESSION, &waits, None, None).await;
    assert_eq!(
        seen,
        json!({"label": "A phone", "device": "phone", "code": asking.code()})
    );
    // without the token of the page, nothing is accepted
    let yes = json!({"accept": true});
    for (session, token, code) in [
        (SESSION, None, 403),
        (SESSION, Some("other"), 403),
        (&"x".repeat(43), Some(token.as_str()), 401),
    ] {
        let no = home
            .browser(session, &waits, token, Some(yes.clone()))
            .await;
        assert_eq!(no.0, code);
    }
    let said = home
        .browser(SESSION, &waits, Some(&token), Some(yes.clone()))
        .await;
    assert_eq!(said, (200, json!({"state": "accepted"})));
    // once
    let twice = home.browser(SESSION, &waits, Some(&token), Some(yes)).await;
    assert_eq!(twice.0, 404);
    let Decision::Accepted(device) = asking.decision().await.unwrap() else {
        panic!("it was accepted")
    };
    let path = home.dir.path().join(format!("grants/{name}.json"));
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let client = Client::new(*device).unwrap();
    client.descriptor().await.unwrap();
    client.stream_before(0, None).await.unwrap();

    let list = "api/gateway/v1/devices";
    let (_, all) = home.browser(SESSION, list, None, None).await;
    assert_eq!(all["devices"][0]["id"], name.as_str());
    assert_eq!(all["devices"][0]["label"], "A phone");
    let gone = format!("{list}/{name}/remove");
    let (code, _) = home
        .browser(SESSION, &gone, Some(&token), Some(json!({})))
        .await;
    assert_eq!(code, 200);
    assert!(client.descriptor().await.is_err());
    let (_, all) = home.browser(SESSION, list, None, None).await;
    assert_eq!(all, json!({"devices": []}));
}

#[tokio::test]
async fn nobody_else_decides_and_a_refusal_leaves_nothing() {
    let other = Home::of("human:2").await;
    let (code, _) = other
        .browser(SESSION, "api/interaction/access", None, None)
        .await;
    assert_eq!(code, 403);
    // somebody that the Home knows, and another than the paired person
    let asking = Asking::new(&format!("{}/i", other.at)).unwrap();
    let page = asking.ask("A phone", "phone").await.unwrap();
    let name = page.split_once("pair?device=").unwrap().1.to_owned();
    let waits = format!("api/gateway/v1/devices/waiting/{name}");
    for body in [None, Some(json!({"accept": true}))] {
        let (code, _) = other.browser(SESSION, &waits, Some("any"), body).await;
        assert_eq!(code, 403);
    }
    let grants = std::fs::read_dir(other.dir.path().join("grants")).unwrap();
    assert_eq!(grants.count(), 0);

    let home = Home::of("human:1").await;
    let asking = Asking::new(&format!("{}/i", home.at)).unwrap();
    let page = asking.ask("A phone", "phone").await.unwrap();
    let name = page.split_once("pair?device=").unwrap().1.to_owned();
    let token = home.token().await;
    let waits = format!("api/gateway/v1/devices/waiting/{name}");
    let no = json!({"accept": false});
    let said = home.browser(SESSION, &waits, Some(&token), Some(no)).await;
    assert_eq!(said, (200, json!({"state": "refused"})));
    assert!(matches!(
        asking.decision().await.unwrap(),
        Decision::Refused
    ));
    assert!(matches!(asking.decision().await.unwrap(), Decision::Gone));
    let grants = std::fs::read_dir(home.dir.path().join("grants")).unwrap();
    assert_eq!(grants.count(), 0);
}

#[test]
fn only_so_many_wait_and_only_what_says_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let grants = Grants {
        folder: dir.path().to_owned(),
        settings: says_at("https://h.example", dir.path(), &ALL, true),
    };
    let asks = Asks::new(Some(dir.path()));
    let ask = |n: usize, label: &str, device: &str| {
        let one = Ask {
            challenge: sha256(n.to_string()),
            label: label.into(),
            device: device.into(),
        };
        asks.ask(&grants, 100, "/i/", one)
    };
    for (label, device) in [("", "phone"), ("a\nb", "phone"), ("a", "car")] {
        assert_eq!(ask(0, label, device), Err(Not::Asked));
    }
    for n in 0..WAITING {
        ask(n, "a", "phone").unwrap();
    }
    assert_eq!(ask(WAITING, "a", "phone"), Err(Not::Full));
    // the same one again is the same
    ask(0, "a", "phone").unwrap();
    let first = sha256("0");
    asks.decide(&grants, 100, &first, true).unwrap();
    assert!(grants.has(&first));
    assert_eq!(
        asks.claim(&grants, 100, "/i/", "0").unwrap()["state"],
        "accepted"
    );
    assert_eq!(ask(0, "a", "phone"), Err(Not::Already));
}

/// The folders of a home whose person is always the same, and who asks there.
struct Kept {
    dir: tempfile::TempDir,
    grants: Grants,
    asks: Asks,
}

impl Kept {
    fn of(home: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("grants");
        std::fs::create_dir(&folder).unwrap();
        let settings = says_at(home, dir.path(), &ALL, true);
        let asks = Asks::new(Some(dir.path()));
        Self {
            grants: Grants { folder, settings },
            asks,
            dir,
        }
    }

    /// An app with this secret asks, and is told its code.
    fn ask(&self, secret: &str, label: &str) -> String {
        let one = Ask {
            challenge: sha256(secret),
            label: label.into(),
            device: "phone".into(),
        };
        let said = self.asks.ask(&self.grants, 100, "/i/", one).unwrap();
        said["code"].as_str().unwrap().to_owned()
    }

    fn approve(&self, code: Option<&str>) -> Chosen {
        self.asks.approve(&self.grants, 100, code, &BY).unwrap()
    }

    fn claim(&self, secret: &str) -> Result<String, Not> {
        let said = self.asks.claim(&self.grants, 100, "/i/", secret)?;
        Ok(said["state"].as_str().unwrap().to_owned())
    }

    /// The one with this secret asked so long before.
    fn before(&self, secret: &str, ago: i64) {
        let path = (self.dir.path()).join(format!("asks/{}.json", sha256(secret)));
        let mut one = read(&path).unwrap();
        one["asked"] = (now() - ago).into();
        write(&path, &one).unwrap();
    }
}

#[tokio::test]
async fn one_approved_from_the_machine_comes_in_by_itself() {
    let home = Home::of("human:1").await;
    let asking = Asking::new(&format!("{}/i", home.at)).unwrap();
    let page = asking.ask("A phone", "phone").await.unwrap();
    let name = page.split_once("pair?device=").unwrap().1.to_owned();
    assert!(matches!(
        asking.decision().await.unwrap(),
        Decision::Waiting
    ));
    let waits = crate::asks(&home.config).unwrap();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0]["code"], asking.code());
    assert_eq!(waits[0]["label"], "A phone");
    assert_eq!(waits[0]["home"], home.at.as_str());
    let done = crate::approve(&home.config, None, &BY).unwrap();
    assert_eq!(done, json!({"state": "accepted", "device": waits[0]}));
    assert!(crate::asks(&home.config).unwrap().is_empty());
    // the page has nothing more to decide, not to refuse it either
    let (token, at) = (
        home.token().await,
        format!("api/gateway/v1/devices/waiting/{name}"),
    );
    let no = json!({"accept": false});
    let said = home.browser(SESSION, &at, Some(&token), Some(no)).await;
    assert_eq!(said.0, 404);
    // the app did nothing but go on asking
    let Decision::Accepted(device) = asking.decision().await.unwrap() else {
        panic!("it was accepted")
    };
    Client::new(*device).unwrap().descriptor().await.unwrap();
    let all = crate::devices(&home.config).unwrap();
    let how = &all[0]["approved"];
    assert_eq!(how["operator"], BY.operator);
    assert_eq!(how["said"], BY.said.unwrap());
    assert_eq!(how["user"], me().unwrap());
    // and its person, where they take it back
    let list = "api/gateway/v1/devices";
    let (_, seen) = home.browser(SESSION, list, None, None).await;
    assert_eq!(seen["devices"][0]["approved"], *how);
}

#[test]
fn a_code_that_ended_lets_nobody_in() {
    let home = Kept::of("https://h.example");
    let code = home.ask("a", "A phone");
    home.before("a", WAIT - 60);
    assert_eq!(home.asks.all(&home.grants, 100).unwrap().len(), 1);
    home.before("a", WAIT);
    assert_eq!(home.approve(Some(&code)), Chosen::Nobody);
    assert_eq!(home.approve(None), Chosen::Nobody);
    assert_eq!(home.claim("a"), Err(NOBODY));
    assert!(!home.grants.has(&sha256("a")));
    // it may ask again, and one of a later clock does not stay for ever
    home.ask("a", "A phone");
    home.before("a", -60);
    assert_eq!(home.approve(Some(&code)), Chosen::Nobody);
}

#[test]
fn a_code_of_another_home_lets_nobody_in() {
    let (one, other) = (Kept::of("https://h.example"), Kept::of("https://o.example"));
    let code = one.ask("a", "A phone");
    assert_eq!(other.approve(Some(&code)), Chosen::Nobody);
    // nor here, if who it was asked of is not who is here now
    says_at("https://o.example", one.dir.path(), &ALL, true);
    assert_eq!(one.approve(Some(&code)), Chosen::Nobody);
    assert_eq!(one.approve(None), Chosen::Nobody);
    assert!(!one.grants.has(&sha256("a")));
    // and not for a person who is not let in any more
    says_at("https://h.example", one.dir.path(), &ALL, false);
    let no = one.asks.approve(&one.grants, 100, Some(&code), &BY);
    assert!(matches!(no, Err(Not::Nobody(_))));
    says_at("https://h.example", one.dir.path(), &ALL, true);
    assert!(matches!(one.approve(Some(&code)), Chosen::Accepted(_)));
}

#[test]
fn a_door_that_starts_again_has_who_waited() {
    let mut home = Kept::of("https://h.example");
    let code = home.ask("a", "A phone");
    let again = |home: &mut Kept| home.asks = Asks::new(Some(home.dir.path()));
    again(&mut home);
    assert_eq!(home.claim("a").unwrap(), "waiting");
    // the same one that asks again is the same
    assert_eq!(home.ask("a", "A phone"), code);
    assert!(matches!(home.approve(Some(&code)), Chosen::Accepted(_)));
    again(&mut home);
    assert_eq!(home.claim("a").unwrap(), "accepted");
    assert_eq!(home.claim("a"), Err(NOBODY));
    // a refusal is not forgotten either
    home.ask("b", "Another");
    let other = sha256("b");
    (home.asks.decide(&home.grants, 100, &other, false)).unwrap();
    again(&mut home);
    assert_eq!(home.approve(None), Chosen::Nobody);
    assert_eq!(home.claim("b").unwrap(), "refused");
}

#[test]
fn of_two_that_wait_none_is_chosen() {
    let home = Kept::of("https://h.example");
    let first = home.ask("a", "The phone of Amelie");
    home.before("a", 90);
    let second = home.ask("b", "Another");
    let Chosen::Choose(all) = home.approve(None) else {
        panic!("it is not known which one")
    };
    let codes: Vec<&str> = all.iter().filter_map(|one| one["code"].as_str()).collect();
    assert_eq!(codes, [&first, &second]);
    assert_eq!(all[0]["label"], "The phone of Amelie");
    assert!(all[0]["asked"].as_i64() < all[1]["asked"].as_i64());
    assert!(!home.grants.has(&sha256("a")) && !home.grants.has(&sha256("b")));
    assert!(matches!(home.approve(Some(&second)), Chosen::Accepted(_)));
    assert_eq!(home.claim("a").unwrap(), "waiting");
    assert_eq!(home.claim("b").unwrap(), "accepted");
    // then one waits, and it is that one
    assert!(matches!(home.approve(None), Chosen::Accepted(_)));
    let nobody = Operator { operator: "", ..BY };
    let no = home.asks.approve(&home.grants, 100, None, &nobody);
    assert_eq!(no, Err(Not::Asked));
}

/// Who let it in is who ended it: one that was cut before it did leaves nothing, the
/// app is told no and asks again, and its person who accepts it then is its person.
#[test]
fn who_did_not_end_it_did_not_do_it() {
    let home = Kept::of("https://h.example");
    let code = home.ask("a", "A phone");
    let may = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&home.grants.folder, mode).unwrap();
    };
    may(0o500);
    let cut = home.asks.approve(&home.grants, 100, Some(&code), &BY);
    assert!(matches!(cut, Err(Not::Now(_))), "{cut:?}");
    may(0o700);
    let name = sha256("a");
    assert!(home.asks.all(&home.grants, 100).unwrap().is_empty());
    assert_eq!(home.claim("a").unwrap(), "refused");
    home.ask("a", "A phone");
    (home.asks.decide(&home.grants, 100, &name, true)).unwrap();
    let all = home.grants.list(100).unwrap();
    assert_eq!((all.len(), &all[0]["approved"]), (1, &Value::Null));
    // Nor does one that somebody let in, was taken back, and its person accepted.
    home.ask("b", "Another");
    assert!(matches!(home.approve(None), Chosen::Accepted(_)));
    let other = sha256("b");
    home.asks.remove(&home.grants, 100, &other).unwrap();
    assert_eq!(home.claim("b").unwrap(), "refused");
    home.ask("b", "Another");
    (home.asks.decide(&home.grants, 100, &other, true)).unwrap();
    let all = home.grants.list(100).unwrap();
    assert!(all.iter().all(|one| one["approved"].is_null()), "{all:?}");
}

/// Taken back before the app learned that it was in: it is out, and nobody is
/// asked about it again. Also where the dashboard let it in, and where who took it back
/// is the dashboard or an earlier release, which do not know that it asked.
#[test]
fn one_that_is_taken_back_does_not_wait_again() {
    for (by_another, let_in_by_it) in [(false, false), (false, true), (true, false)] {
        let home = Kept::of("https://h.example");
        let code = home.ask("a", "A phone");
        let name = sha256("a");
        let asked = home.dir.path().join(format!("asks/{name}.json"));
        let before = std::fs::read(&asked).unwrap();
        assert!(matches!(home.approve(None), Chosen::Accepted(_)));
        if let_in_by_it {
            std::fs::write(&asked, before).unwrap();
        }
        if by_another {
            home.grants.remove(100, &name).unwrap();
        } else {
            home.asks.remove(&home.grants, 100, &name).unwrap();
        }
        assert!(home.asks.all(&home.grants, 100).unwrap().is_empty());
        assert_eq!(home.approve(Some(&code)), Chosen::Nobody);
        let page = home.asks.waiting(&home.grants, 100, &name);
        assert_eq!(page, Err(NOBODY));
        assert!(home.grants.list(100).unwrap().is_empty());
        assert_eq!(home.claim("a").unwrap(), "refused");
    }
    // What is no device of theirs is not taken back, and one that waits goes on.
    let home = Kept::of("https://h.example");
    home.ask("a", "A phone");
    let no = home.asks.remove(&home.grants, 100, &sha256("a"));
    assert!(matches!(no, Err(Not::Nobody(_))));
    assert_eq!(home.claim("a").unwrap(), "waiting");
}
