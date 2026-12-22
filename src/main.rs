use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, Result};
use clap::Parser;
use hermes::{Config, Hermes};

/// Local intercepting proxy for web security study.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Project (history, scope, rules, settings)
    #[arg(long, default_value = "default")]
    project: String,
    /// Where the CA and projects are kept [default: ~/.local/share/hermes]
    #[arg(long)]
    data_dir: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1:9080")]
    proxy_addr: SocketAddr,
    #[arg(long, default_value = "127.0.0.1:9081")]
    app_addr: SocketAddr,
    /// Allow listening on addresses other machines can reach
    #[arg(long)]
    allow_remote: bool,
    /// Open the UI in the browser
    #[arg(long)]
    open: bool,
}

fn open_ui(url: &str) {
    let app = format!("--app={url}");
    for browser in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "xdg-open",
    ] {
        let arg = if browser == "xdg-open" { url } else { &app };
        let spawned = std::process::Command::new(browser)
            .arg(arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = spawned {
            std::thread::spawn(move || child.wait());
            return;
        }
    }
    tracing::warn!("no browser found; open {url}");
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let data_dir = cli
        .data_dir
        .or_else(hermes::default_data_dir)
        .context("set --data-dir: HOME is not set")?;
    let running = Hermes::start(Config {
        project: cli.project,
        data_dir,
        proxy_addr: cli.proxy_addr,
        app_addr: cli.app_addr,
        allow_remote: cli.allow_remote,
    })
    .await?;
    let app = &running.app;
    // A wildcard address cannot be browsed to; loopback reaches it.
    let mut ui = app.app_addr;
    if ui.ip().is_unspecified() {
        ui.set_ip([127, 0, 0, 1].into());
    }
    let url = format!("http://{ui}/");
    println!(
        "proxy  {}\nui     {url}\nCA     {url}api/ca.pem",
        app.proxy_addr
    );
    if cli.open {
        open_ui(&url);
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = tokio::signal::ctrl_c() => r?,
        _ = term.recv() => {}
    }
    running.shutdown().await;
    Ok(())
}
