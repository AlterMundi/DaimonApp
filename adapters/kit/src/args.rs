//! Command line of an adapter and of its helper processes.
//!
//! `ADAPTER --profile P --state-dir D [--native PROGRAM] [--native-arg A]...
//! [--version-arg A]... [--env K=V]... [--env-file K=PATH]... [--option K=V]... [--test-faults]`
//!
//! `{state_dir}` in a native argument, a version argument or an environment
//! value is replaced by the state directory. The harness gets exactly the
//! environment given with `--env` (F16).
//!
//! Helpers the harness launches (stripped of any environment):
//! `ADAPTER --mcp SOCKET [--placeholder K=V]...` and `ADAPTER --hook SOCKET EVENT`.
//!
//! `ADAPTER --supervise PROGRAM [ARG]...` runs a harness that is a tree of
//! processes and owns all of them ([`crate::child::supervise`]).

use std::path::PathBuf;

/// The adapter's configuration.
#[derive(Debug, Clone, Default)]
pub struct Args {
    /// Capability profile.
    pub profile: String,
    /// The harness name the core selected (declared in the descriptor).
    pub harness: Option<String>,
    /// State directory (journals, locks, bridge sockets).
    pub state_dir: PathBuf,
    /// The native harness program.
    pub native: Option<String>,
    /// Arguments of the native program.
    pub native_args: Vec<String>,
    /// Arguments that make the native program print its version.
    pub version_args: Vec<String>,
    /// The harness's whole environment.
    pub env: Vec<(String, String)>,
    /// Backend options.
    pub options: Vec<(String, String)>,
    /// Honour the worker-crash directives of the conformance suite.
    pub test_faults: bool,
}

impl Args {
    /// A backend option.
    pub fn option(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// What this process is.
#[derive(Debug, Clone)]
pub enum Mode {
    /// The adapter.
    Adapter(Args),
    /// The MCP helper (controller tools).
    Mcp {
        /// Bridge socket.
        socket: PathBuf,
        /// Placeholders the helper was given.
        placeholders: Vec<(String, String)>,
    },
    /// A hook helper.
    Hook {
        /// Bridge socket.
        socket: PathBuf,
        /// Hook event name.
        event: String,
    },
    /// The owner of a harness's processes: the program and its arguments.
    Supervise(Vec<String>),
}

fn pair(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .ok_or_else(|| format!("expected K=V, got {s}"))
}

/// Parses the process arguments (without the program name).
pub fn parse(argv: &[String]) -> Result<Mode, String> {
    if let Some(("--supervise", program)) = argv.split_first().map(|(a, p)| (a.as_str(), p)) {
        return Ok(Mode::Supervise(program.to_vec()));
    }
    let mut it = argv.iter();
    let mut a = Args {
        profile: "default".into(),
        state_dir: PathBuf::from("."),
        version_args: Vec::new(),
        ..Args::default()
    };
    let mut version_given = false;
    let mut placeholders = Vec::new();
    let mut mcp = None;
    let mut hook = None;
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--profile" => a.profile = value()?,
            "--harness" if mcp.is_none() => a.harness = Some(value()?),
            "--state-dir" => a.state_dir = PathBuf::from(value()?),
            "--native" => a.native = Some(value()?),
            "--native-arg" => a.native_args.push(value()?),
            "--version-arg" => {
                version_given = true;
                a.version_args.push(value()?);
            }
            "--env" => a.env.push(pair(&value()?)?),
            // A secret read from a file, so it never appears in any argv.
            "--env-file" => {
                let (k, path) = pair(&value()?)?;
                let v = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                a.env.push((k, v.trim().to_string()));
            }
            "--option" => a.options.push(pair(&value()?)?),
            "--test-faults" => a.test_faults = true,
            "--placeholder" => placeholders.push(pair(&value()?)?),
            "--mcp" => mcp = Some(PathBuf::from(value()?)),
            "--hook" => {
                let socket = PathBuf::from(value()?);
                hook = Some((socket, value()?));
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if let Some(socket) = mcp {
        return Ok(Mode::Mcp {
            socket,
            placeholders,
        });
    }
    if let Some((socket, event)) = hook {
        return Ok(Mode::Hook { socket, event });
    }
    if !version_given {
        a.version_args.push("--version".into());
    }
    let dir = a.state_dir.display().to_string();
    let sub = |s: &mut String| *s = s.replace("{state_dir}", &dir);
    if let Some(n) = a.native.as_mut() {
        sub(n);
    }
    a.native_args.iter_mut().for_each(sub);
    a.version_args.iter_mut().for_each(sub);
    a.env.iter_mut().for_each(|(_, v)| sub(v));
    Ok(Mode::Adapter(a))
}
