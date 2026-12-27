//! A minimal HTTP/1.1 client and server over `std::net` (one request per
//! connection): the loopback Bot API relay and the status port with its
//! operator controls.
//! Taken from the test entry's; the two binaries share no library.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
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
    let (status, length, mut reader) = match exchange(url, headers, body, timeout) {
        Ok(answer) => answer,
        Err(sent) => return sent,
    };
    let mut body = Vec::new();
    let read = match length {
        Some(n) => usize::try_from(n).map_or(Err(ErrorKind::OutOfMemory.into()), |n| {
            body.resize(n, 0);
            reader.read_exact(&mut body)
        }),
        None => reader.read_to_end(&mut body).map(|_| ()),
    };
    if read.is_err() {
        return Sent::Unacknowledged;
    }
    Sent::Answered { status, body }
}

/// How a download into a file ended.
#[derive(Debug)]
pub enum Saved {
    /// The whole body of a `200` is in the file.
    Whole,
    /// The server answered another status; nothing was written.
    Status(u16),
    /// The answer announced more than the bound, or no length: nothing was
    /// written.
    TooLarge,
    /// `goes_on` said to stop while it came.
    Stopped,
    /// The file could not be written.
    Unwritten(std::io::Error),
    /// The connection could not be made: nothing was sent.
    Refused,
    /// The request was written and no complete answer came back.
    Unacknowledged,
}

/// POSTs a body and writes the answer of a `200`, which must announce its
/// length and be no more than `most` bytes, into `out` as it comes: a file of
/// any size never sits in memory (#1844). `goes_on` is asked between pieces.
pub fn post_into(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
    most: u64,
    out: &mut dyn Write,
    goes_on: &dyn Fn() -> bool,
) -> Saved {
    let (status, length, mut reader) = match exchange(url, headers, body, timeout) {
        Ok(answer) => answer,
        Err(Sent::Refused) => return Saved::Refused,
        Err(_) => return Saved::Unacknowledged,
    };
    if status != 200 {
        return Saved::Status(status);
    }
    let Some(length) = length.filter(|n| *n <= most) else {
        return Saved::TooLarge;
    };
    let mut left = length;
    let mut piece = vec![0; 256 * 1024];
    while left > 0 {
        if !goes_on() {
            return Saved::Stopped;
        }
        let want = usize::try_from(left.min(piece.len() as u64)).unwrap_or(piece.len());
        match reader.read(&mut piece[..want]) {
            Ok(0) | Err(_) => return Saved::Unacknowledged,
            Ok(n) => {
                if let Err(e) = out.write_all(&piece[..n]) {
                    return Saved::Unwritten(e);
                }
                left -= n as u64;
            }
        }
    }
    Saved::Whole
}

/// Sends a request and reads the head of its answer: the status, the length
/// it announces and the rest to read.
fn exchange(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Option<u64>, BufReader<TcpStream>), Sent> {
    let (host, path) = split_url(url).ok_or(Sent::Refused)?;
    let addr = host.to_socket_addrs().ok().and_then(|mut a| a.next());
    let addr = addr.ok_or(Sent::Refused)?;
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| Sent::Refused)?;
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
        return Err(Sent::Unacknowledged);
    }
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    match reader.read_line(&mut status_line) {
        Ok(0) | Err(_) => return Err(Sent::Unacknowledged),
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
            return Err(Sent::Unacknowledged);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse::<u64>().ok();
        }
    }
    Ok((status, length, reader))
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
