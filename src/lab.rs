//! The practice lab, carried in the binary: `hermaion learn` writes it to the data folder and
//! runs it with Node. It listens on loopback only and ends with Hermaion.

use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

use crate::app::App;

/// Tried first, so that the lab's address, and a scope made for it, stay the same.
pub const PORTS: (u16, u16) = (9082, 9083);
/// The first version with everything the lab uses.
const NODE: u32 = 24;
const START: Duration = Duration::from_secs(15);

#[derive(RustEmbed)]
#[folder = "lab"]
struct Files;

#[derive(Deserialize, Serialize, Clone, Copy)]
pub struct Ports {
    pub http: u16,
    pub https: u16,
}

pub struct Lab {
    pub http: u16,
    pub https: u16,
    child: Child,
    /// Kept open: the lab may still write to it.
    _stdout: BufReader<ChildStdout>,
}

impl Lab {
    fn running(&mut self) -> Option<Ports> {
        let ports = Ports {
            http: self.http,
            https: self.https,
        };
        matches!(self.child.try_wait(), Ok(None)).then_some(ports)
    }

    /// Ends the lab. It also ends by itself when this process does, however that happens.
    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

/// Fails, saying what to install, unless `node` can run the lab.
pub async fn check_node(program: &str) -> Result<()> {
    let need = format!("the practice lab needs Node.js {NODE} or newer (https://nodejs.org)");
    let Ok(out) = Command::new(program).arg("--version").output().await else {
        bail!("{need}, and `{program}` was not found");
    };
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let major = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|m| m.parse::<u32>().ok());
    match major {
        Some(m) if m >= NODE => Ok(()),
        _ => bail!("{need}, and `{program}` is {version:?}"),
    }
}

fn unpack(dir: &Path) -> Result<()> {
    for name in Files::iter() {
        // The tests and the README are not needed to run it.
        if name != "server.mjs" && name != "package.json" && !name.starts_with("lib/") {
            continue;
        }
        let path = dir.join(name.as_ref());
        let parent = path.parent().context("a file without a folder")?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
        let file = Files::get(&name).context("an embedded file is missing")?;
        std::fs::write(&path, file.data).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// The addresses of this app's lab, which is started unless it runs. `ports` are tried first.
pub async fn ensure(app: &App, ports: (u16, u16)) -> Result<Ports> {
    let mut lab = app.lab.lock().await;
    if let Some(ports) = lab.as_mut().and_then(Lab::running) {
        return Ok(ports);
    }
    lab.insert(start(&app.data_dir, ports).await?)
        .running()
        .context("the lab stopped at once")
}

/// `None` when it does not run, or is only starting.
pub fn ports(app: &App) -> Option<Ports> {
    app.lab.try_lock().ok()?.as_mut()?.running()
}

/// Starts the lab on `ports`, or on free ones if those are taken.
pub async fn start(data_dir: &Path, ports: (u16, u16)) -> Result<Lab> {
    let dir = data_dir.join("lab");
    unpack(&dir)?;
    match run(&dir, ports).await {
        Ok(lab) => Ok(lab),
        Err(_) if ports != (0, 0) => run(&dir, (0, 0)).await,
        Err(e) => Err(e),
    }
}

async fn run(dir: &Path, (http, https): (u16, u16)) -> Result<Lab> {
    let mut child = Command::new("node")
        .args(["--no-warnings", "server.mjs", "--until-stdin-closes"])
        .arg(format!("--http-port={http}"))
        .arg(format!("--https-port={https}"))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("starting node")?;
    let mut stdout = BufReader::new(child.stdout.take().context("no output from the lab")?);
    let mut line = String::new();
    tokio::time::timeout(START, stdout.read_line(&mut line))
        .await
        .context("the lab did not start in time")??;
    let ports: Ports =
        serde_json::from_str(&line).context("the lab stopped before it was listening")?;
    Ok(Lab {
        http: ports.http,
        https: ports.https,
        child,
        _stdout: stdout,
    })
}
