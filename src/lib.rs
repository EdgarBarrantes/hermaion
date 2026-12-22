//! Hermes: a local intercepting proxy for security study. See docs/ARCHITECTURE.md.

pub mod api;
pub mod app;
pub mod ca;
pub mod codec;
pub mod events;
pub mod exchange;
pub mod intercept;
pub mod model;
pub mod proxy;
pub mod rules;
pub mod scope;
pub mod store;

use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::net::TcpListener;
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

/// `$XDG_DATA_HOME/hermes`, or `~/.local/share/hermes`.
pub fn default_data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("hermes"))
}

pub struct Hermes {
    pub app: Arc<App>,
    tasks: [JoinHandle<()>; 2],
}

impl Hermes {
    pub async fn start(config: Config) -> Result<Hermes> {
        let name = &config.project;
        if name.is_empty()
            || name.starts_with('.')
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            bail!("project names use letters, digits, '-', '_' and '.'");
        }
        for addr in [config.proxy_addr, config.app_addr] {
            if !addr.ip().is_loopback() {
                if !config.allow_remote {
                    bail!("{addr} is not a loopback address; pass --allow-remote if you mean it");
                }
                tracing::warn!("{addr} is reachable from the network: anyone there can use it");
            }
        }
        let projects = config.data_dir.join("projects");
        // History holds cookies and passwords of the labs: readable by the owner only.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&projects)
            .with_context(|| format!("creating {}", projects.display()))?;
        let ca = ca::Ca::load_or_create(&config.data_dir.join("ca"))?;
        let events = events::Events::default();
        let store = store::Store::open(&projects.join(format!("{name}.db")), events.clone())?;
        let bind = async |addr| {
            TcpListener::bind(addr)
                .await
                .with_context(|| format!("listening on {addr}"))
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
        let router = api::router(app.clone());
        let tasks = [
            tokio::spawn(proxy::run(app.clone(), proxy)),
            tokio::spawn(async move {
                if let Err(e) = axum::serve(web, router).await {
                    tracing::error!("app listener: {e}");
                }
            }),
        ];
        Ok(Hermes { app, tasks })
    }

    /// Stop listening, release held messages and write out the history.
    pub async fn shutdown(self) {
        for task in &self.tasks {
            task.abort();
        }
        self.app.intercept.configure(Some(false), None, None);
        // Let released exchanges record what they were doing.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let app = self.app.clone();
        let _ = tokio::task::spawn_blocking(move || app.store.close()).await;
    }
}
