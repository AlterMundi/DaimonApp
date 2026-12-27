//! A loopback HTTP server for the unit tests: each request is recorded and
//! answered by the test's function (status, content type, body).

use std::io::{BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// A recorded request: its path, its authorization header, its body and its
/// `User-Agent`.
pub type Seen = Arc<Mutex<Vec<(String, String, String, String)>>>;

/// Starts the server; its base URL and what it saw.
pub fn serve(
    answer: impl Fn(&str, &str, usize) -> (u16, &'static str, String) + Send + 'static,
) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let (path, auth, body, agent) = read(&mut reader);
            let n = {
                let mut l = log.lock().unwrap();
                l.push((path.clone(), auth, body.clone(), agent));
                l.len()
            };
            let (status, kind, out) = answer(&path, &body, n);
            let _ = write!(
                conn,
                "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                out.len()
            );
        }
    });
    (base, seen)
}

fn read(r: &mut impl std::io::BufRead) -> (String, String, String, String) {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let path = line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let (mut len, mut auth, mut agent) = (0, String::new(), String::new());
    loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':').unwrap();
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = v.trim().parse().unwrap(),
            "authorization" => auth = v.trim().to_string(),
            "user-agent" => agent = v.trim().to_string(),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    std::io::Read::read_exact(r, &mut body).unwrap();
    (path, auth, String::from_utf8(body).unwrap(), agent)
}
