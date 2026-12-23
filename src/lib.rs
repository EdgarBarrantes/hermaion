//! Hermaion: a local intercepting proxy for security study. See docs/ARCHITECTURE.md.

pub mod actions;
pub mod api;
pub mod app;
pub mod browser;
pub mod budget;
pub mod ca;
pub mod codec;
pub mod events;
pub mod exchange;
pub mod extensions;
pub mod gate;
pub mod intercept;
pub mod intruder;
pub mod lab;
pub mod listen;
pub mod mcp;
pub mod model;
pub mod proxy;
pub mod rules;
pub mod scope;
pub mod store;

use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app::App;

pub struct Config {
    pub project: String,
    pub data_dir: PathBuf,
    pub proxy_addr: SocketAddr,
    pub app_addr: SocketAddr,
    /// Permit non-loopback listeners (rule 1).
    pub allow_remote: bool,
}

/// `$XDG_DATA_HOME/hermaion`, or `~/.local/share/hermaion`.
pub fn default_data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("hermaion"))
}

pub struct Hermaion {
    pub app: Arc<App>,
    proxy: JoinHandle<()>,
    web: JoinHandle<()>,
    extensions: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

impl Hermaion {
    pub async fn start(config: Config) -> Result<Hermaion> {
        let name = &config.project;
        if name.is_empty()
            || name.starts_with('.')
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            bail!("project names use letters, digits, '-', '_' and '.'");
        }
        let (proxy_addr, app_addr) = (config.proxy_addr, config.app_addr);
        // The app has no authentication: it stays on this machine, whatever the flags say.
        if !app_addr.ip().is_loopback() {
            bail!(
                "{app_addr} is not a loopback address. The UI, API and MCP listener has no \
                 password and only listens on this machine, also with --allow-remote. To use \
                 Hermaion from another machine, forward the port over SSH: \
                 ssh -L {0}:127.0.0.1:{0} user@this-machine",
                app_addr.port()
            );
        }
        if !proxy_addr.ip().is_loopback() && !config.allow_remote {
            bail!("{proxy_addr} is not a loopback address; pass --allow-remote if you mean it");
        }
        listen::raise_descriptor_limit();
        let projects = config.data_dir.join("projects");
        // History holds cookies and passwords of the labs: readable by the owner only.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&projects)
            .with_context(|| format!("creating {}", projects.display()))?;
        make_private(&projects, &projects.join(format!("{name}.db")))?;
        let ca = ca::Ca::load_or_create(&config.data_dir.join("ca"))?;
        let events = events::Events::default();
        let store = store::Store::open(&projects.join(format!("{name}.db")), events.clone())?;
        let bind = async |addr| {
            TcpListener::bind(addr).await.map_err(|e| match e.kind() {
                std::io::ErrorKind::AddrInUse => anyhow::anyhow!(
                    "{addr} is in use: is Hermaion running already? Stop it first, or pick \
                         other ports with --proxy-addr and --app-addr"
                ),
                _ => anyhow::Error::new(e).context(format!("listening on {addr}")),
            })
        };
        let proxy = bind(config.proxy_addr).await?;
        let web = bind(config.app_addr).await?;
        let app = App::new(
            config.project,
            config.data_dir,
            proxy.local_addr()?,
            web.local_addr()?,
            ca,
            store,
            events,
        )
        .await?;
        if !app.proxy_addr.ip().is_loopback() {
            eprintln!("{}", remote_warning(app.proxy_addr, app.app_addr));
        }
        // Before anybody can ask for the list.
        extensions::look(&app).await;
        let router = api::router(app.clone());
        let (stop, stopped) = watch::channel(false);
        let web = listen::AppListener::new(web);
        let served = app.clone();
        Ok(Hermaion {
            proxy: tokio::spawn(proxy::run(app.clone(), proxy, stopped)),
            web: tokio::spawn(async move {
                listen::serve(web, router, served).await;
            }),
            extensions: tokio::spawn(extensions::run(app.clone())),
            stop,
            app,
        })
    }

    /// Stop listening, release held messages, give exchanges under way a moment and write
    /// out the history.
    pub async fn shutdown(self) {
        self.web.abort();
        self.extensions.abort();
        let _ = self.stop.send(true);
        self.app.intruder.shutdown();
        if let Some(lab) = self.app.lab.lock().await.take() {
            lab.stop().await;
        }
        self.app.intercept.configure(Some(false), None, None);
        let _ = self.proxy.await;
        self.app.extensions.shutdown().await;
        let app = self.app.clone();
        let _ = tokio::task::spawn_blocking(move || app.store.close()).await;
    }
}

/// What `--allow-remote` with a proxy on the network means, in plain words.
fn remote_warning(proxy: SocketAddr, app: SocketAddr) -> String {
    format!(
        "WARNING: --allow-remote: the proxy listens on {proxy}, not only for this machine.\n  \
         It has no password. Anyone who can reach that address can:\n    \
         - use Hermaion as an open proxy to every other host this machine can reach (LAN and VPN \
         included), from this machine's address\n    \
         - write into your history, and into the intercept queue while intercept is on\n  \
         Their requests to this machine itself (loopback, link-local, its own addresses) are \
         refused.\n  \
         The UI, API and MCP stay on {app}. From another machine use: ssh -L {0}:127.0.0.1:{0} \
         user@this-machine",
        app.port()
    )
}

/// History holds what the labs were sent: the directory and every file in it are for the
/// owner only. A new database is created that way, and SQLite gives its WAL the same mode.
fn make_private(projects: &Path, db: &Path) -> Result<()> {
    let set = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .with_context(|| format!("restricting {}", path.display()))
    };
    set(projects, 0o700)?;
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(db)
        .with_context(|| format!("creating {}", db.display()))?;
    for entry in std::fs::read_dir(projects)? {
        let entry = entry?;
        // Not through links: they may point at files that are none of ours.
        if entry.file_type()?.is_file() {
            set(&entry.path(), 0o600)?;
        }
    }
    Ok(())
}
