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

const SESSION: &str = "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh";

/// A Home that knows one session, and the door of the person that it is of.
struct Home {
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
            state: None,
            sounds: None,
        };
        let (app, follows, _) = crate::serve::app(config).unwrap();
        // As the one in front of it has it: at a path of the Home.
        let app = Router::new().nest("/i", app);
        tokio::spawn(async move { axum::serve(listen, app).await });
        Self {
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
    let asks = Asks::default();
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
