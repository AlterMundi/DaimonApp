//! The Rust client in the conformance test of the API
//! (`tests/gateway_client_conformance_io.py`): one JSON request per line of
//! its input and one JSON answer per line of its output.
//!
//! Usage: `gateway_client_conformance BASE DEVICE_FILE`

use std::io::{BufRead, Write};

use daimon_client::{Client, Error, Press, v1};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case")]
enum Request {
    Descriptor {},
    List {},
    StreamAfter { after: i64 },
    StreamBefore { before: i64 },
    Instructions { named: Vec<String> },
    EventText { seq: i64 },
    File { event: Box<v1::StreamEvent> },
    Submit { original: v1::OriginalSubmit },
    Receipt { id: v1::OriginalId },
    Updates { id: v1::OriginalId },
}

fn told<T: serde::Serialize>(answer: Result<T, Error>) -> Value {
    let error = match answer {
        Ok(value) => return json!({"ok": true, "value": value}),
        Err(error) => error,
    };
    let word = match &error {
        Error::AccessEnded(_) => "access_ended",
        Error::Denied(_) => "denied",
        Error::AttemptRefused(_) => "attempt_refused",
        Error::Unconfirmed(_) => "unconfirmed",
        Error::Unsent(_) => "unsent",
        Error::Refused(_) => "refused",
        Error::NotKnown(_) => "not_known",
        Error::Unavailable(_) => "unavailable",
        Error::NoVoice { .. } => "no_voice",
    };
    json!({"ok": true, "error": word, "detail": error.to_string()})
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let (Some(base), Some(file)) = (arguments.next(), arguments.next()) else {
        return Err("usage: gateway_client_conformance BASE DEVICE_FILE".into());
    };
    let client = Client::at(&base, serde_json::from_slice(&std::fs::read(file)?)?)?;
    let mut output = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let answer = match serde_json::from_str(&line?)? {
            Request::Descriptor {} => told(client.descriptor().await),
            Request::List {} => told(client.originals().await),
            Request::StreamAfter { after } => told(client.stream_after(after).await),
            Request::StreamBefore { before } => told(client.stream_before(before, None).await),
            Request::Instructions { named } => told(client.instructions(&named).await),
            Request::EventText { seq } => told(client.event_text(seq).await),
            Request::File { event } => {
                let files = event.files();
                let file = files.first().ok_or("the event names no file")?;
                told(client.file(event.seq, file).await)
            }
            Request::Submit { original } => told(client.submit(&original, Press::new()).await),
            Request::Receipt { id } => told(client.receipt(&id).await),
            Request::Updates { id } => told(client.updates(&id).await),
        };
        writeln!(output, "{answer}")?;
        output.flush()?;
    }
    Ok(())
}
