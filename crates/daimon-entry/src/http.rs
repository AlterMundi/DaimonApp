//! A minimal HTTP/1.1 client and server over `std::net` (one request per
//! connection): the loopback Bot API relay and the status port with its
//! operator controls.
//! Taken from the test entry's; the two binaries share no library.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// How a client request ended.
#[derive(Debug)]
pub enum Sent {
    /// The server answered.
    Answered {
        /// Status code.
        status: u16,
        /// Body.
        body: Vec<u8>,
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

/// POSTs a body with these headers.
pub fn post(url: &str, headers: &[(&str, &str)], body: &[u8], timeout: Duration) -> Sent {
    let Some((host, path)) = split_url(url) else {
        return Sent::Refused;
    };
    let Some(addr) = host.to_socket_addrs().ok().and_then(|mut a| a.next()) else {
        return Sent::Refused;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return Sent::Refused;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for part in headers.iter().flat_map(|(k, v)| [*k, ": ", *v, "\r\n"]) {
        head.push_str(part);
    }
    head.push_str("\r\n");
    if stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body))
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
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse::<usize>().ok();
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
    Sent::Answered { status, body }
}

/// One server request.
pub struct Request {
    /// Method.
    pub method: String,
    /// Path with query.
    pub path: String,
    /// The `Authorization` header, when there is one.
    pub authorization: Option<String>,
    /// The body (at most [`MAX_BODY`] bytes; a longer one is not read).
    pub body: Vec<u8>,
}

/// The largest request body the server reads.
pub const MAX_BODY: usize = 64 * 1024;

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
    // A client that never sends what it announced does not hold a thread.
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut authorization = None;
    let mut length = 0;
    let mut header = String::new();
    while reader.read_line(&mut header)? > 0 && !header.trim_end().is_empty() {
        if let Some((k, v)) = header.trim_end().split_once(':') {
            if k.eq_ignore_ascii_case("authorization") {
                authorization = Some(v.trim().to_string());
            } else if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse::<usize>().unwrap_or(usize::MAX);
            }
        }
        header.clear();
    }
    let (status, out) = if length > MAX_BODY {
        (413, r#"{"error":"body too large"}"#.to_string())
    } else {
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        handler(&Request {
            method,
            path,
            authorization,
            body,
        })
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
        out.len()
    )?;
    stream.flush()
}
