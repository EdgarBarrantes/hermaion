//! Starts Chrome: the testing browser (through the proxy, with its own profile) and the UI
//! window. Neither is stopped with Hermaion: they belong to the user.

use std::ffi::OsString;
use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::actions::{ActionError, invalid};
use crate::app::App;

const NAMES: [&str; 4] = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
];

/// Switch off what Chrome sends on its own (updates, account sync, component and model downloads,
/// clock and AI feature checks, a connection to the search engine kept ready, questions to Google
/// about the forms of a page): the testing browser would send it through Hermaion and fill the
/// history, the UI window straight out. With them an idle Chrome 159 sends nothing. The only
/// protection among them is Safe Browsing's online lookup of the addresses visited; nothing here
/// changes how pages are isolated or certificates are judged.
const QUIET: [&str; 7] = [
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--disable-default-apps",
    "--no-pings",
    "--disable-domain-reliability",
    "--disable-features=SafeBrowsingHashPrefixRealTimeLookups,AimEnabled,PreconnectToSearch,\
     PreconnectToSearchDesktop,OptimizationHints,NetworkTimeServiceQuerying,AutofillServerCommunication",
];

/// How long a browser is watched for an immediate failure, such as a missing display.
const WATCH: Duration = Duration::from_millis(800);

fn find() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    NAMES.iter().find_map(|name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
    })
}

fn flag(name: &str, value: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut arg = OsString::from(name);
    arg.push(value);
    arg
}

/// A wildcard listener is reached over loopback.
fn reachable(mut addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            [127, 0, 0, 1].into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    addr
}

/// Arguments of the testing browser. The CA is trusted by its key and for this profile only;
/// certificate errors that do not involve the Hermaion CA still show.
pub fn proxied_args(profile: &Path, proxy: SocketAddr, ca_spki: &str, url: &str) -> Vec<OsString> {
    let mut args = vec![
        flag("--user-data-dir=", profile),
        flag("--proxy-server=", reachable(proxy).to_string()),
        // Chrome skips the proxy for loopback unless told otherwise, and labs live there.
        "--proxy-bypass-list=<-loopback>".into(),
        flag("--ignore-certificate-errors-spki-list=", ca_spki),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
    ];
    args.extend(QUIET.map(Into::into));
    args.push(url.into());
    args
}

/// Arguments of the UI window: its own profile too, or it would join a running browser and
/// take over that one's proxy.
pub fn ui_args(profile: &Path, url: &str) -> Vec<OsString> {
    let mut args = vec![
        flag("--user-data-dir=", profile),
        "--no-proxy-server".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
    ];
    args.extend(QUIET.map(Into::into));
    args.push(flag("--app=", url));
    args
}

/// Start it in its own process group, so Ctrl-C on Hermaion does not reach it. Returns the pid
/// and, if it ended almost at once, how.
async fn spawn(program: &Path, args: &[OsString]) -> io::Result<(u32, Option<ExitStatus>)> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Reaps the process whenever it ends.
    std::thread::spawn(move || {
        if let Ok(status) = child.wait() {
            let _ = tx.send(status);
        }
    });
    let ended = tokio::time::timeout(WATCH, rx).await;
    Ok((pid, ended.ok().and_then(|r| r.ok())))
}

fn profile(app: &App, name: &str) -> Result<PathBuf> {
    let dir = app.data_dir.join(name);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    // Chrome would read a relative path from its own working directory.
    Ok(dir.canonicalize()?)
}

/// Open the testing browser. Returns its pid.
pub async fn launch(app: &App, url: Option<&str>) -> Result<u32, ActionError> {
    launch_program(app, find(), url).await
}

/// [`launch`] with the program already looked for.
pub async fn launch_program(
    app: &App,
    program: Option<PathBuf>,
    url: Option<&str>,
) -> Result<u32, ActionError> {
    let url = url.filter(|u| !u.is_empty()).unwrap_or("about:blank");
    // Anything else could be read as a command line switch or open a local file.
    let web = ["http://", "https://"].iter().any(|s| {
        url.get(..s.len())
            .is_some_and(|u| u.eq_ignore_ascii_case(s))
    });
    if url != "about:blank" && (!web || url.contains(|c: char| c.is_whitespace() || c.is_control()))
    {
        return Err(invalid("url must start with http:// or https://"));
    }
    let program = program.ok_or_else(|| {
        ActionError::NotFound(format!(
            "no Chrome or Chromium found (looked for {} in PATH)",
            NAMES.join(", ")
        ))
    })?;
    let args = proxied_args(
        &profile(app, "browser")?,
        app.proxy_addr,
        &app.ca.spki_sha256,
        url,
    );
    // The user can do something about these two, so they are told what happened.
    let (pid, ended) = spawn(&program, &args).await.map_err(|e| {
        ActionError::Conflict(format!("{} could not be started: {e}", program.display()))
    })?;
    match ended {
        // Zero: the window was handed to a testing browser that is already open.
        Some(status) if !status.success() => Err(ActionError::Conflict(format!(
            "{} stopped at once ({status}); is there a display to open a window on?",
            program.display()
        ))),
        _ => Ok(pid),
    }
}

/// Open the UI in an app window, or in the default browser without Chrome.
pub async fn open_ui(app: &App) -> Result<()> {
    let url = format!("http://{}/", reachable(app.app_addr));
    let ended = match find() {
        Some(program) => spawn(&program, &ui_args(&profile(app, "ui-window")?, &url)).await,
        None => spawn(Path::new("xdg-open"), &[url.clone().into()]).await,
    };
    match ended {
        Ok((_, Some(status))) if !status.success() => {
            anyhow::bail!("the browser stopped at once ({status}); open {url} yourself")
        }
        Ok(_) => Ok(()),
        Err(e) => anyhow::bail!("no browser could be started ({e}); open {url} yourself"),
    }
}
