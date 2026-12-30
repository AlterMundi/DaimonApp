//! Command line of an adapter and of its helper processes.
//!
//! `ADAPTER --profile P --state-dir D [--native PROGRAM] [--native-arg A]...
//! [--version-arg A]... [--env K=V]... [--env-file K=PATH]... [--option K=V]... [--mcp-servers LIST]
//! [--plugin-dir DIRECTORY]... [--test-faults] [--check-config] [--check-body]
//! [--check-servers CONVERSATION]`
//!
//! `{state_dir}` in a native argument, a version argument or an environment
//! value is replaced by the state directory. The harness gets exactly the
//! environment given with `--env` and `--env-file` (F16); the file is private
//! to this user (mode 0600).
//!
//! `--check-config` reads the configuration and exits: 0, or 2 with the reason.
//! `--check-body` prints whether the Matrix body that the harness signs as is
//! verified now (`body`: null without one), and exits: it starts nothing.
//! `--check-servers CONVERSATION` prints what a native start of it would make
//! of the owner's list now (`servers`: each with its state, and the reason of
//! one left out; `wait_for_the_body`: those that lack only a verified Matrix
//! body), and exits: it starts nothing either.
//!
//! Helpers the harness launches (stripped of any environment):
//! `ADAPTER --mcp SOCKET [--placeholder K=V]...`, `ADAPTER --hook SOCKET EVENT`
//! and `ADAPTER [--env K=V]... [--env-file K=PATH]... [--tool T]... --mcp-exec COMMAND [ARG]...`
//! (an MCP server the owner selected, see [`crate::servers`]).
//!
//! `ADAPTER --supervise PROGRAM [ARG]...` runs a harness that is a tree of
//! processes and owns all of them ([`crate::child::supervise`]).

use std::path::PathBuf;

use crate::custody::secret;
use crate::servers::Servers;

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
    /// The MCP servers the owner selected (`--mcp-servers`).
    pub servers: Option<Servers>,
    /// The project's work record (`--option work-record=PATH`).
    pub record: Option<Box<crate::WorkRecord>>,
    /// The plugin directories the owner selected (`--plugin-dir`).
    pub plugins: Vec<PathBuf>,
    /// Only say how the Matrix body stands (`--check-body`).
    pub check_body: bool,
    /// Only say which of the owner's servers a native start of this
    /// conversation would give (`--check-servers`).
    pub check_servers: Option<String>,
    /// Only check the configuration (`--check-config`).
    pub check: bool,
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

    /// The same configuration for a harness that has this HOME.
    #[must_use]
    pub fn at_home(&self, home: &str) -> Self {
        let mut args = self.clone();
        args.env.retain(|(k, _)| k != "HOME");
        args.env.push(("HOME".into(), home.into()));
        args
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
    /// An MCP server the owner selected.
    McpExec {
        /// Its command line.
        command: Vec<String>,
        /// Its environment.
        env: Vec<(String, String)>,
        /// The values of it that are secret.
        secrets: Vec<String>,
        /// Its allowed tools; all when empty.
        tools: Vec<String>,
        /// The harness and the owner's list that select the Matrix body it
        /// signs as.
        signs_as: Option<(String, PathBuf)>,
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
        .ok_or_else(|| "expected K=V".to_string())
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
    let mut tools = Vec::new();
    let mut secrets = Vec::new();
    let mut signs_as = None;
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
            // A secret read from a private file, so it never appears in any argv.
            "--env-file" => {
                let (k, path) = pair(&value()?)?;
                let v = secret(&PathBuf::from(path)).map_err(|e| format!("{arg}: {e}"))?;
                secrets.push(v.clone());
                a.env.push((k, v));
            }
            "--mcp-servers" => a.servers = Some(Servers::load(&PathBuf::from(value()?))?),
            "--plugin-dir" => {
                let directory = PathBuf::from(value()?);
                if !directory.is_absolute() {
                    return Err(format!("{arg} must be an absolute path"));
                }
                a.plugins.push(directory);
            }
            "--check-config" => a.check = true,
            "--check-body" => a.check_body = true,
            "--check-servers" => a.check_servers = Some(value()?),
            "--tool" => tools.push(value()?),
            "--signs-as" => {
                signs_as = Some(pair(&value()?).map(|(h, list)| (h, PathBuf::from(list)))?);
            }
            "--mcp-exec" => {
                return Ok(Mode::McpExec {
                    command: it.cloned().collect(),
                    env: a.env,
                    secrets,
                    tools,
                    signs_as,
                });
            }
            "--option" => {
                let (key, of) = pair(&value()?)?;
                if key == "work-record" {
                    a.record = Some(Box::new(crate::WorkRecord::load(&PathBuf::from(&of))?));
                }
                a.options.push((key, of));
            }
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
