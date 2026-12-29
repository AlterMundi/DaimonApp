//! The local bridge between localharness and the signed-in subscription.
//!
//! localharness takes a model only with a Gemini API (or Vertex) endpoint. The
//! adapter gives it a Gemini API endpoint whose base URL is this bridge, on
//! the loopback, with a dummy key that goes nowhere. The bridge serves
//! `POST /v1beta/models/{model}:streamGenerateContent?alt=sse` (and
//! `:generateContent`): it wraps the body as Code Assist takes it,
//! `{project, model, userAgent: "antigravity", requestId, request}`, sends it
//! to `https://daily-cloudcode-pa.googleapis.com/v1internal:…` (the host agy
//! 1.6.1 itself uses) with the account's OAuth bearer, and gives back each
//! event's `response`. The project is the one `v1internal:loadCodeAssist`
//! names for the account. Every call carries agy's own `User-Agent`, read
//! from the installed agy (`ua`): Code Assist serves Gemini 4 only to it.
//! Nothing else is served, and the bridge reaches
//! nothing else than that host and Google's OAuth token endpoint: no Gemini
//! API key, no Vertex, no Application Default Credentials.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::token::{Origin, TokenSource};

/// The one Code Assist host the bridge may call.
pub const CODE_ASSIST: &str = "https://daily-cloudcode-pa.googleapis.com";
/// The largest request body sent on. Code Assist served one of 51 MB; the
/// Gemini API documents 100 MB, Code Assist documents nothing.
const MAX_BODY: usize = 64 * 1024 * 1024;
/// The largest one read from localharness, which sends every file the model
/// looked at again in each request.
const MAX_READ: usize = 1 << 30;
/// What the model reads in place of a file that is left out.
const LEFT_OUT: &str = "This file was left out of the request: the media of this conversation no longer fit. To see it again, view a smaller version of it.";
/// What the person reads when a conversation cannot be sent at all.
const TOO_LARGE: &str = "this conversation is too large to send, even without the files looked at in it; /renew opens a new session";
/// The largest error body kept.
const MAX_ERROR: u64 = 64 * 1024;

/// A URL the bridge may call: exactly the Google one, or (tests only) a plain
/// HTTP server on the loopback.
pub fn allowed_url(url: &str, google: &str) -> Result<(), String> {
    let loopback = url.strip_prefix("http://127.0.0.1:").is_some_and(|rest| {
        rest.split('/')
            .next()
            .is_some_and(|p| p.parse::<u16>().is_ok())
    });
    if url == google || loopback {
        Ok(())
    } else {
        Err(format!(
            "{url} is not {google}: the bridge calls nothing else"
        ))
    }
}

/// What Code Assist takes for one Gemini API request body.
pub fn wrap(project: &str, model: &str, request_id: &str, body: &Value) -> Value {
    json!({
        "project": project,
        "model": model,
        "userAgent": "antigravity",
        "requestId": request_id,
        "request": body,
    })
}

/// What a Gemini API client reads of one Code Assist answer or event: its
/// `response`, or the whole when it has none.
pub fn unwrap(event: Value) -> Value {
    match event {
        Value::Object(mut o) if o.contains_key("response") => {
            o.remove("response").unwrap_or(Value::Null)
        }
        other => other,
    }
}

/// A request localharness made: its method, path and body.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    /// `POST`, `GET`...
    pub method: String,
    /// The path with its query.
    pub path: String,
    /// The body.
    pub body: Vec<u8>,
}

/// Reads one HTTP/1.1 request (`Content-Length` or chunked).
pub fn read_request(from: &mut impl BufRead) -> Result<Request, String> {
    let mut line = String::new();
    from.read_line(&mut line).map_err(|e| e.to_string())?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return Err("not a request".into());
    };
    let (method, path) = (method.to_string(), path.to_string());
    let (mut length, mut chunked, mut head) = (0usize, false, 0usize);
    loop {
        line.clear();
        let n = from.read_line(&mut line).map_err(|e| e.to_string())?;
        head += n;
        if n == 0 || head > 64 * 1024 {
            return Err("headers cut short or too long".into());
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            if k == "content-length" {
                length = v.parse().map_err(|_| "a bad length")?;
            } else if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            from.read_line(&mut line).map_err(|e| e.to_string())?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| "a bad chunk")?;
            if size == 0 {
                line.clear();
                let _ = from.read_line(&mut line);
                break;
            }
            if body.len() + size > MAX_READ {
                return Err(TOO_LARGE.into());
            }
            let at = body.len();
            body.resize(at + size, 0);
            from.read_exact(&mut body[at..])
                .map_err(|e| e.to_string())?;
            line.clear();
            from.read_line(&mut line).map_err(|e| e.to_string())?;
        }
    } else {
        if length > MAX_READ {
            return Err(TOO_LARGE.into());
        }
        body.resize(length, 0);
        from.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    Ok(Request { method, path, body })
}

/// A wrapped request as it is sent, within `limit`: when it is larger, the
/// oldest files in it are left out until it fits, so the next request leaves
/// out the same ones. A tool's result takes no text among its files: its
/// `response` says it. None: it does not fit without them either.
pub fn fit(mut wrapped: Value, limit: usize) -> Option<String> {
    loop {
        let sent = wrapped.to_string();
        let Some(mut over) = sent.len().checked_sub(limit).filter(|o| *o > 0) else {
            return Some(sent);
        };
        let before = over;
        let mut leaves = |part: &Value| {
            let file = part["inlineData"]["data"].as_str().map_or(0, str::len);
            let out = over > 0 && file > LEFT_OUT.len();
            if out {
                over = over.saturating_sub(file - LEFT_OUT.len());
            }
            out
        };
        let contents = wrapped["request"]["contents"].as_array_mut();
        let parts = contents.into_iter().flatten();
        for part in parts.filter_map(|c| c["parts"].as_array_mut()).flatten() {
            if let Some(result) = part.get_mut("functionResponse") {
                let Some(files) = result.get_mut("parts").and_then(Value::as_array_mut) else {
                    continue;
                };
                let all = files.len();
                files.retain(|f| !leaves(f));
                if files.len() < all
                    && let Some(said) = result["response"].as_object_mut()
                {
                    said.insert("left_out".into(), json!(LEFT_OUT));
                }
            } else if part.get("thoughtSignature").is_none() && leaves(part) {
                *part = json!({ "text": LEFT_OUT });
            }
        }
        if over == before {
            return None;
        }
    }
}

/// The model and the method of a Gemini API path
/// (`/v1beta/models/gemini-3-flash:streamGenerateContent?alt=sse`).
pub fn route(path: &str) -> Option<(String, String)> {
    let path = path.split('?').next()?;
    let rest = path
        .strip_prefix("/v1beta/models/")
        .or_else(|| path.strip_prefix("/v1/models/"))?;
    let (model, method) = rest.rsplit_once(':')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    };
    (ok(model) && ok(method)).then(|| (model.to_string(), method.to_string()))
}

/// Something the bridge tells the adapter (a line of the relay).
pub type Tell = Arc<dyn Fn(Value) + Send + Sync>;

/// The bridge of one localharness process.
pub struct Bridge {
    token: TokenSource,
    upstream: String,
    project: Mutex<Option<String>>,
    user_agent: String,
    http: reqwest::blocking::Client,
    tell: Tell,
}

impl Bridge {
    /// A bridge to `upstream` (Code Assist, or a test server on the loopback)
    /// with this account's token; `project` when the owner gave it, or else
    /// the one `loadCodeAssist` names; every call with `user_agent` (agy's
    /// own, see `ua`).
    pub fn new(
        token: TokenSource,
        upstream: &str,
        project: Option<String>,
        user_agent: &str,
        tell: Tell,
    ) -> Result<Self, String> {
        allowed_url(upstream, CODE_ASSIST)?;
        reqwest::header::HeaderValue::from_str(user_agent)
            .map_err(|_| format!("{user_agent:?} is no header value"))?;
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(None)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            token,
            upstream: upstream.into(),
            project: Mutex::new(project),
            user_agent: user_agent.into(),
            http,
            tell,
        })
    }

    /// Serves localharness on `listener` until the process ends.
    pub fn serve(self: Arc<Self>, listener: TcpListener) {
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { continue };
                let bridge = Arc::clone(&self);
                std::thread::spawn(move || bridge.connection(conn));
            }
        });
    }

    fn connection(&self, conn: TcpStream) {
        let Ok(read) = conn.try_clone() else { return };
        let mut reader = BufReader::new(read);
        let mut out = conn;
        let request = match read_request(&mut reader) {
            Ok(r) => r,
            Err(e) => {
                if e == TOO_LARGE {
                    self.not_sent(None);
                }
                let _ = respond(&mut out, 400, &error_body(400, &e));
                return;
            }
        };
        let routed = route(&request.path).filter(|_| request.method == "POST");
        let result = match routed {
            Some((model, method)) if method == "streamGenerateContent" => {
                self.stream(&model, &request.body, &mut out)
            }
            Some((model, method)) if method == "generateContent" => {
                self.generate(&model, &request.body, &mut out)
            }
            _ => respond(
                &mut out,
                404,
                &error_body(404, "the bridge serves only generateContent"),
            )
            .map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            (self.tell)(json!({ "relay": "bridge_error", "error": e }));
        }
    }

    /// Tells the adapter that this request is dropped here for its size.
    fn not_sent(&self, model: Option<&str>) {
        (self.tell)(json!({ "relay": "upstream", "status": 400, "model": model,
                            "not_sent": TOO_LARGE }));
    }

    /// Keeps the token fresh ahead of its expiry, as agy does while it runs:
    /// checked every minute, refreshed within five minutes of its end. A
    /// change of its health is told.
    pub fn keep_fresh(self: Arc<Self>) {
        std::thread::spawn(move || {
            let mut last: Option<bool> = None;
            loop {
                let now = self.token.access(None);
                let ok = now.is_ok();
                if last != Some(ok) || matches!(now, Ok((_, Origin::Refreshed))) {
                    (self.tell)(match &now {
                        Ok((_, origin)) => json!({ "relay": "token", "ok": true,
                            "origin": format!("{origin:?}").to_ascii_lowercase() }),
                        Err(e) => json!({ "relay": "token", "ok": false, "error": e }),
                    });
                }
                last = Some(ok);
                std::thread::sleep(Duration::from_secs(60));
            }
        });
    }

    /// The project of the account, once.
    pub fn project(&self) -> Result<String, String> {
        let mut known = self
            .project
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(p) = known.as_ref() {
            return Ok(p.clone());
        }
        let body = json!({ "metadata": {
            "ideType": "ANTIGRAVITY", "platform": "PLATFORM_UNSPECIFIED", "pluginType": "GEMINI" } });
        let (status, v) = self.call_json("loadCodeAssist", &body)?;
        if status != 200 {
            return Err(format!("loadCodeAssist: {status} {}", message(&v)));
        }
        let project = match &v["cloudaicompanionProject"] {
            Value::String(s) => Some(s.clone()),
            o => o["id"].as_str().map(String::from),
        }
        .filter(|p| !p.is_empty())
        .ok_or("loadCodeAssist named no project")?;
        *known = Some(project.clone());
        Ok(project)
    }

    /// The account's models as `fetchAvailableModels` gives them.
    pub fn models(&self) -> Result<Value, String> {
        let project = self.project()?;
        let (status, v) = self.call_json("fetchAvailableModels", &json!({ "project": project }))?;
        if status != 200 {
            return Err(format!("fetchAvailableModels: {status} {}", message(&v)));
        }
        Ok(v)
    }

    /// A plain call with the token, refreshed once if refused.
    fn call_json(&self, method: &str, body: &Value) -> Result<(u16, Value), String> {
        let r = self.send(method, &body.to_string(), false)?;
        let status = r.status().as_u16();
        let v = r.json().unwrap_or(Value::Null);
        Ok((status, v))
    }

    /// Sends one request; a 401 refreshes the token and sends it again once.
    fn send(
        &self,
        method: &str,
        body: &str,
        sse: bool,
    ) -> Result<reqwest::blocking::Response, String> {
        let url = format!(
            "{}/v1internal:{method}{}",
            self.upstream,
            if sse { "?alt=sse" } else { "" }
        );
        let mut failed: Option<String> = None;
        loop {
            let (token, origin) = self.token.access(failed.as_deref()).inspect_err(|e| {
                (self.tell)(json!({ "relay": "token", "ok": false, "error": e }));
            })?;
            if origin == Origin::Refreshed {
                (self.tell)(json!({ "relay": "token", "ok": true, "origin": "refreshed" }));
            }
            let r = self
                .http
                .post(&url)
                .bearer_auth(&token)
                .header("Content-Type", "application/json")
                .header("User-Agent", &self.user_agent)
                .body(body.to_string())
                .send()
                .map_err(|e| format!("{method}: {e}"))?;
            if r.status().as_u16() == 401 && failed.is_none() {
                failed = Some(token);
                continue;
            }
            return Ok(r);
        }
    }

    /// What is sent for this body, or the status and the reason of its refusal.
    fn wrapped(&self, model: &str, body: &[u8]) -> Result<String, (u16, String)> {
        let body: Value =
            serde_json::from_slice(body).map_err(|e| (502, format!("the body: {e}")))?;
        let id = uuid::Uuid::now_v7().to_string();
        let project = self.project().map_err(|e| (502, e))?;
        fit(wrap(&project, model, &id, &body), MAX_BODY).ok_or_else(|| {
            self.not_sent(Some(model));
            (400, TOO_LARGE.into())
        })
    }

    fn stream(&self, model: &str, body: &[u8], out: &mut TcpStream) -> Result<(), String> {
        let wrapped = match self.wrapped(model, body) {
            Ok(w) => w,
            Err((status, e)) => return refuse(out, status, &e),
        };
        let r = match self.send("streamGenerateContent", &wrapped, true) {
            Ok(r) => r,
            Err(e) => return refuse(out, 502, &e),
        };
        let status = r.status().as_u16();
        if status != 200 {
            return self.upstream_error(model, status, r, out);
        }
        out.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        )
        .map_err(|e| e.to_string())?;
        let mut data = String::new();
        for line in BufReader::new(r).lines() {
            let line = line.map_err(|e| format!("the stream: {e}"))?;
            if let Some(d) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(d.trim_start());
                continue;
            }
            if line.trim().is_empty() && !data.is_empty() {
                forward(out, &std::mem::take(&mut data))?;
            }
        }
        if !data.is_empty() {
            forward(out, &data)?;
        }
        out.flush().map_err(|e| e.to_string())
    }

    fn generate(&self, model: &str, body: &[u8], out: &mut TcpStream) -> Result<(), String> {
        let wrapped = match self.wrapped(model, body) {
            Ok(w) => w,
            Err((status, e)) => return refuse(out, status, &e),
        };
        let r = match self.send("generateContent", &wrapped, false) {
            Ok(r) => r,
            Err(e) => return refuse(out, 502, &e),
        };
        let status = r.status().as_u16();
        if status != 200 {
            return self.upstream_error(model, status, r, out);
        }
        let v: Value = r.json().map_err(|e| e.to_string())?;
        respond(out, 200, &unwrap(v).to_string()).map_err(|e| e.to_string())
    }

    /// Code Assist refused: localharness gets the same status and body (its
    /// retries and errors follow), and the adapter is told, with the reset
    /// of the model's quota for a 429.
    fn upstream_error(
        &self,
        model: &str,
        status: u16,
        r: reqwest::blocking::Response,
        out: &mut TcpStream,
    ) -> Result<(), String> {
        let mut bytes = Vec::new();
        let _ = r.take(MAX_ERROR).read_to_end(&mut bytes);
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let mut told = json!({ "relay": "upstream", "status": status, "model": model,
                               "message": message(&v) });
        if status == 429
            && let Some(reset) = self.models().ok().and_then(|m| reset_of(&m, model))
        {
            told["reset"] = json!(reset);
        }
        (self.tell)(told);
        let body = if v.is_null() {
            error_body(status, &String::from_utf8_lossy(&bytes))
        } else {
            v.to_string()
        };
        respond(out, status, &body).map_err(|e| e.to_string())
    }
}

/// When the model's quota resets, from `fetchAvailableModels`, while it has
/// none left.
pub fn reset_of(models: &Value, model: &str) -> Option<u64> {
    let quota = &models["models"][model]["quotaInfo"];
    let left = quota["remainingFraction"].as_f64().unwrap_or(0.0);
    (left <= 0.0)
        .then(|| {
            quota["resetTime"]
                .as_str()
                .and_then(crate::token::rfc3339_ms)
        })
        .flatten()
}

fn message(v: &Value) -> String {
    v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .unwrap_or_default()
        .chars()
        .take(2048)
        .collect()
}

fn forward(out: &mut TcpStream, data: &str) -> Result<(), String> {
    let event: Value = serde_json::from_str(data).map_err(|e| format!("an event: {e}"))?;
    let line = format!("data: {}\r\n\r\n", unwrap(event));
    out.write_all(line.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())
}

/// A Google API error, as a Gemini API client reads one.
pub fn error_body(status: u16, text: &str) -> String {
    json!({ "error": { "code": status, "message": text, "status": "BRIDGE" } }).to_string()
}

fn refuse(out: &mut TcpStream, status: u16, text: &str) -> Result<(), String> {
    respond(out, status, &error_body(status, text)).map_err(|e| e.to_string())?;
    Err(text.into())
}

fn respond(out: &mut impl Write, status: u16, body: &str) -> std::io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        if status == 200 { "OK" } else { "Error" },
        body.len()
    )?;
    out.flush()
}

#[cfg(test)]
#[path = "../tests/unit/bridge.rs"]
mod tests;
