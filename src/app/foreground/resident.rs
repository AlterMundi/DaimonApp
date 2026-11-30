//! The independently supervised transport for the existing foreground JSONL protocol.
use crate::interaction::ResidentWorkerConfig;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
};

const PROTOCOL: &str = "daimon.resident-worker/v1";
const BROKER_FRAME_BYTES: u64 = 529_408;
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);

type Request = (Value, tokio::sync::oneshot::Sender<Result<Value>>);

#[derive(Clone)]
struct Broker(mpsc::Sender<Request>);

impl Broker {
    async fn request(&self, request: Value) -> Result<Value> {
        let (reply, response) = tokio::sync::oneshot::channel();
        self.0
            .send((request, reply))
            .await
            .map_err(|_| anyhow::anyhow!("Resident worker connection closed"))?;
        response
            .await
            .context("Resident worker receipt unavailable")?
    }
}

pub(super) struct ResidentInput {
    broker: Broker,
    seq: u64,
}

impl ResidentInput {
    pub(super) async fn abort(&self) -> Result<()> {
        let response = self.broker.request(json!({"operation":"abort"})).await?;
        ensure!(
            response["aborted"] == true,
            "Resident worker abort was not confirmed"
        );
        Ok(())
    }

    pub(super) async fn send(&mut self, frame: Value) -> Result<()> {
        let response = self
            .broker
            .request(json!({"operation":"input","seq":self.seq,"frame":frame}))
            .await?;
        ensure!(
            response["status"] == "written",
            "Resident worker did not confirm the input write"
        );
        self.seq += 1;
        Ok(())
    }
}

pub(super) struct ResidentOutput {
    broker: Broker,
    cursor: u64,
}

impl ResidentOutput {
    pub(super) fn cursor(&self) -> u64 {
        self.cursor
    }

    async fn next(&mut self) -> Result<Value> {
        let mut delay = 20;
        loop {
            let value = self
                .broker
                .request(json!({"operation":"output","after":self.cursor}))
                .await?;
            if value["pending"] != true {
                return Ok(value);
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
            delay = (delay * 2).min(160);
        }
    }

    pub(super) async fn receive(&mut self) -> Result<Value> {
        let value = self.next().await?;
        ensure!(
            value["cursor"].as_u64() == Some(self.cursor + 1),
            "Resident worker output sequence changed"
        );
        let frame = value["frame"]
            .as_object()
            .context("Resident worker did not provide an output frame")?;
        self.cursor += 1;
        Ok(Value::Object(frame.clone()))
    }

    pub(super) async fn finish(&mut self) -> Result<()> {
        let value = self.next().await?;
        ensure!(
            value["terminal"]["status"] == "exited" && value["terminal"]["code"] == 0,
            "Resident worker exited without a verified outcome"
        );
        let release = self
            .broker
            .request(json!({"operation":"release","after":self.cursor}))
            .await?;
        ensure!(
            release["released"] == true,
            "Resident worker release was not confirmed"
        );
        Ok(())
    }
}

async fn read(stream: &mut BufReader<UnixStream>) -> Result<Value> {
    let mut line = Vec::new();
    let n = stream
        .take(BROKER_FRAME_BYTES + 1)
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        n as u64 <= BROKER_FRAME_BYTES && line.last() == Some(&b'\n'),
        "Invalid resident worker response"
    );
    Ok(serde_json::from_slice(&line)?)
}

async fn exchange(stream: &mut BufReader<UnixStream>, request: Value) -> Result<Value> {
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    ensure!(
        line.len() as u64 <= BROKER_FRAME_BYTES,
        "Resident worker request exceeds its bound"
    );
    stream.get_mut().write_all(&line).await?;
    let response = read(stream).await?;
    ensure!(
        response.get("error").is_none(),
        "Resident worker refused the operation"
    );
    Ok(response)
}

pub(super) async fn launch(
    config: &ResidentWorkerConfig,
    command: &[String],
    attempt: &str,
) -> Result<(ResidentInput, ResidentOutput)> {
    use std::{os::unix::fs::MetadataExt, process::Stdio};
    ensure!(
        config.systemd_run.is_absolute()
            && config.state_root.is_absolute()
            && config
                .broker_command
                .first()
                .is_some_and(|program| std::path::Path::new(program).is_absolute()),
        "Resident worker launcher, broker and state must be configured with absolute paths"
    );
    let attempt =
        uuid::Uuid::parse_str(attempt).context("Resident worker attempt requires a UUID")?;
    let root = tokio::fs::symlink_metadata(&config.state_root).await?;
    // The directory and its contents are created and retained by the receiver.
    ensure!(
        root.is_dir() && root.uid() == unsafe { libc::geteuid() } && root.mode() & 0o777 == 0o700,
        "Resident worker state root must be a private receiver directory"
    );
    let state = config.state_root.join(attempt.simple().to_string());
    let socket = state.join("worker.sock");
    ensure!(
        state
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "Resident worker attempt already exists"
    );
    let unit = format!("daimon-worker-{}.service", attempt.simple());
    let mut working_directory = std::ffi::OsString::from("--working-directory=");
    working_directory.push(std::env::current_dir()?);
    let mut launcher = tokio::process::Command::new(&config.systemd_run);
    launcher
        .args([
            "--user",
            "--collect",
            "--quiet",
            "--unit",
            &unit,
            "--property=Type=exec",
            "--property=TimeoutStopSec=5",
            "--property=RuntimeMaxSec=24h",
            "--property=KillMode=control-group",
        ])
        .arg(working_directory)
        .arg("--")
        .args(&config.broker_command)
        .arg("--state")
        .arg(&state)
        .arg("--")
        .args(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let launch = launcher.kill_on_drop(true).status();
    ensure!(
        tokio::time::timeout(ATTACH_TIMEOUT, launch)
            .await??
            .success(),
        "Resident worker service launch was not confirmed"
    );
    attach_new(socket).await
}

async fn attach_new(socket: PathBuf) -> Result<(ResidentInput, ResidentOutput)> {
    let mut stream = tokio::time::timeout(ATTACH_TIMEOUT, async {
        loop {
            match UnixStream::connect(&socket).await {
                Ok(stream) => return Ok::<_, std::io::Error>(BufReader::new(stream)),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .context("Resident worker did not become reachable")??;
    tokio::time::timeout(ATTACH_TIMEOUT, async {
        ensure!(
            read(&mut stream).await?["attached"] == true,
            "Resident worker already has a collector"
        );
        let status = exchange(&mut stream, json!({"operation":"status"})).await?;
        ensure!(
            status["protocol"] == PROTOCOL
                && status["binding"].is_null()
                && status["lastOutput"] == 0,
            "Resident worker is incompatible or has an existing attempt"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let (requests, mut queue) = mpsc::channel::<Request>(2);
    tokio::spawn(async move {
        while let Some((request, response)) = queue.recv().await {
            // This task owns the wire exchange even if a caller drops its
            // receive future while steering. A later request cannot read the
            // acknowledgement to a different operation.
            let result = tokio::time::timeout(ATTACH_TIMEOUT, exchange(&mut stream, request))
                .await
                .context("Resident worker did not return a receipt")
                .and_then(|value| value);
            let failed = result.is_err();
            let _ = response.send(result);
            if failed {
                break;
            }
        }
    });
    let broker = Broker(requests);
    Ok((
        ResidentInput {
            broker: broker.clone(),
            seq: 1,
        },
        ResidentOutput { broker, cursor: 0 },
    ))
}
