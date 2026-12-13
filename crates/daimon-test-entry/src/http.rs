//! A minimal HTTP/1.1 client and server over `std::net`, enough for the
//! fake surfaces of the journeys (JSON bodies). The client keeps a
//! connection per host and thread for the next request when the server
//! keeps it open (cross-check a6); the server answers one request per
//! connection.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

thread_local! {
    /// Open connections kept for reuse, per host (one per thread and host).
    static KEPT: RefCell<HashMap<String, TcpStream>> = RefCell::new(HashMap::new());
}

/// A kept connection the server has not closed (nothing to read on it):
/// otherwise it is dropped and a new one is made, before anything is sent.
fn kept(host: &str) -> Option<TcpStream> {
    let stream = KEPT.with(|k| k.borrow_mut().remove(host))?;
    stream.set_nonblocking(true).ok()?;
    let mut probe = [0u8; 1];
    let open =
        matches!(stream.peek(&mut probe), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    stream.set_nonblocking(false).ok()?;
    open.then_some(stream)
}

/// Connections made so far by this process (for tests).
static CONNECTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How a client request ended.
#[derive(Debug)]
pub enum Sent {
    /// The server answered.
    Answered {
        /// Status code.
        status: u16,
        /// Body.
        body: String,
    },
    /// The connection could not be made: nothing was sent.
    Refused,
    /// The request was written and no complete answer came back.
    Unacknowledged,
}

fn split_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    Some((host.to_string(), format!("/{path}")))
}

/// POSTs a JSON body.
pub fn post(url: &str, body: &str, timeout: Duration) -> Sent {
    request("POST", url, body, timeout)
}

/// GETs a URL.
pub fn get(url: &str, timeout: Duration) -> Sent {
    request("GET", url, "", timeout)
}

fn request(method: &str, url: &str, body: &str, timeout: Duration) -> Sent {
    let Some((host, path)) = split_url(url) else {
        return Sent::Refused;
    };
    let mut stream = if let Some(s) = kept(&host) {
        s
    } else {
        let Some(addr) = host.to_socket_addrs().ok().and_then(|mut a| a.next()) else {
            return Sent::Refused;
        };
        let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
            return Sent::Refused;
        };
        CONNECTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = s.set_nodelay(true);
        s
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
        body.len()
    );
    if stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body.as_bytes()))
        .is_err()
    {
        return Sent::Unacknowledged;
    }
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    match reader.read_line(&mut status_line) {
        Ok(0) | Err(_) => return Sent::Unacknowledged,
        Ok(_) => {}
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // Kept only when the server speaks 1.1 and does not close it.
    let mut keep = status_line.starts_with("HTTP/1.1");
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return Sent::Unacknowledged;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse::<usize>().ok();
            }
            if k.eq_ignore_ascii_case("connection") && v.trim().eq_ignore_ascii_case("close") {
                keep = false;
            }
        }
    }
    let mut body = Vec::new();
    let read = match length {
        Some(n) => {
            body.resize(n, 0);
            reader.read_exact(&mut body).map(|()| n)
        }
        None => reader.read_to_end(&mut body),
    };
    if read.is_err() {
        return Sent::Unacknowledged;
    }
    if keep && length.is_some() {
        let stream = reader.into_inner();
        KEPT.with(|k| k.borrow_mut().insert(host, stream));
    }
    Sent::Answered {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

/// One server request.
pub struct Request {
    /// Method.
    pub method: String,
    /// Path with query.
    pub path: String,
    /// Body.
    pub body: String,
}

/// Serves requests on a listener, one thread per connection.
pub fn serve(
    listener: &TcpListener,
    handler: impl Fn(&Request) -> (u16, String) + Send + Sync + 'static,
) {
    let handler = std::sync::Arc::new(handler);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let handler = handler.clone();
        std::thread::spawn(move || {
            let _ = handle(stream, &*handler);
        });
    }
}

fn handle(stream: TcpStream, handler: &dyn Fn(&Request) -> (u16, String)) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut length = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let (status, out) = handler(&Request {
        method,
        path,
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
        out.len()
    )?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::{CONNECTS, Sent, post};

    /// A server that keeps connections open for `keep` requests each, then
    /// closes them; returns its base URL.
    fn server(keep: usize) -> String {
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return String::new();
        };
        let url = format!(
            "http://{}",
            listener
                .local_addr()
                .map(|a| a.to_string())
                .unwrap_or_default()
        );
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let Ok(clone) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(clone);
                    let mut out = stream;
                    for n in 0..keep {
                        let mut length = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            let line = line.trim_end();
                            if line.is_empty() {
                                break;
                            }
                            if let Some(v) = line.strip_prefix("Content-Length: ") {
                                length = v.parse().unwrap_or(0);
                            }
                        }
                        let mut body = vec![0; length];
                        if std::io::Read::read_exact(&mut reader, &mut body).is_err() {
                            return;
                        }
                        let last = n + 1 == keep;
                        let ending = if last { "Connection: close\r\n" } else { "" };
                        let _ = write!(
                            out,
                            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n{ending}\r\nok"
                        );
                        let _ = out.flush();
                    }
                });
            }
        });
        url
    }

    #[test]
    fn a_kept_connection_serves_the_next_request() {
        let url = server(3);
        let before = CONNECTS.load(Ordering::Relaxed);
        for _ in 0..3 {
            assert!(matches!(
                post(&url, "{}", Duration::from_secs(2)),
                Sent::Answered { status: 200, .. }
            ));
        }
        assert_eq!(
            CONNECTS.load(Ordering::Relaxed) - before,
            1,
            "three requests, one connection"
        );
        // The server closed it after the third: the next request makes a
        // new connection instead of failing on the closed one.
        std::thread::sleep(Duration::from_millis(50));
        assert!(matches!(
            post(&url, "{}", Duration::from_secs(2)),
            Sent::Answered { status: 200, .. }
        ));
        assert_eq!(CONNECTS.load(Ordering::Relaxed) - before, 2);
    }
}
