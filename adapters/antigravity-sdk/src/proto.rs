//! The two binary messages of the localharness handshake (localharness.proto
//! of google-antigravity 0.1.24): `InputConfig` on its standard input and
//! `OutputConfig` on its standard output, each after its length as a 4-byte
//! little-endian integer. Everything after them is protobuf JSON on the
//! WebSocket.

use std::io::{Read, Write};

/// `InputConfig { storage_directory = 1; client_info = 4 }` with
/// `ClientInfo { language = 1; version = 2; os = 4 }`.
pub fn input_config(storage: &str) -> Vec<u8> {
    let mut client = Vec::new();
    field_str(&mut client, 1, "rust");
    field_str(&mut client, 2, env!("CARGO_PKG_VERSION"));
    field_str(&mut client, 4, "linux");
    let mut out = Vec::new();
    field_str(&mut out, 1, storage);
    field_bytes(&mut out, 4, &client);
    out
}

/// Writes one length-prefixed message.
pub fn write_framed(to: &mut impl Write, message: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(message.len()).map_err(std::io::Error::other)?;
    to.write_all(&len.to_le_bytes())?;
    to.write_all(message)?;
    to.flush()
}

/// Reads one length-prefixed message of at most `most` bytes.
pub fn read_framed(from: &mut impl Read, most: usize) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > most {
        return Err(std::io::Error::other(format!(
            "a handshake message of {len} bytes"
        )));
    }
    let mut message = vec![0u8; len];
    from.read_exact(&mut message)?;
    Ok(message)
}

/// `OutputConfig { int32 port = 1; string api_key = 2 }`.
pub fn output_config(message: &[u8]) -> Result<(u16, String), String> {
    let (mut port, mut key) = (None, None);
    let mut at = 0;
    while at < message.len() {
        let tag = varint(message, &mut at)?;
        match (tag >> 3, tag & 7) {
            (1, 0) => {
                let p = varint(message, &mut at)?;
                port = Some(u16::try_from(p).map_err(|_| format!("port {p}"))?);
            }
            (number, 2) => {
                let len = usize::try_from(varint(message, &mut at)?).map_err(|e| e.to_string())?;
                let end = at.checked_add(len).filter(|e| *e <= message.len());
                let bytes = &message[at..end.ok_or("a field runs past the message")?];
                if number == 2 {
                    key = Some(String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())?);
                }
                at += len;
            }
            (_, 0) => {
                varint(message, &mut at)?;
            }
            (number, wire) => return Err(format!("field {number} of wire type {wire}")),
        }
    }
    match (port, key) {
        (Some(p), Some(k)) if p > 0 && !k.is_empty() => Ok((p, k)),
        _ => Err("no port or key".into()),
    }
}

fn varint(b: &[u8], at: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*at).ok_or("a number runs past the message")?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("a number of more than 64 bits".into())
}

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn field_bytes(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
    put_varint(out, (number << 3) | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn field_str(out: &mut Vec<u8>, number: u64, s: &str) {
    field_bytes(out, number, s.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_config_names_the_storage_and_the_client() {
        let m = input_config("/s");
        assert_eq!(&m[..4], &[0x0a, 2, b'/', b's']);
        assert_eq!(m[4], 0x22); // field 4, length-delimited
        assert!(m.windows(4).any(|w| w == b"rust"));
    }

    #[test]
    fn output_config_reads_port_and_key_and_skips_the_rest() {
        let mut m = Vec::new();
        put_varint(&mut m, 1 << 3);
        put_varint(&mut m, 41_115);
        put_varint(&mut m, 7 << 3); // an unknown number
        put_varint(&mut m, 5);
        field_str(&mut m, 2, "k3y");
        assert_eq!(output_config(&m), Ok((41_115, "k3y".into())));
        assert!(output_config(&m[..3]).is_err());
        assert!(output_config(&[]).is_err());
    }

    #[test]
    fn framing_round_trips_and_bounds() {
        let mut buf = Vec::new();
        write_framed(&mut buf, b"abc").unwrap();
        assert_eq!(buf, [3, 0, 0, 0, b'a', b'b', b'c']);
        assert_eq!(read_framed(&mut &buf[..], 8).unwrap(), b"abc");
        assert!(read_framed(&mut &buf[..], 2).is_err());
    }
}
