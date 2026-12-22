use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;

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
    #[arg(long, global = true, default_value = "127.0.0.1:9081")]
    app_addr: SocketAddr,
    /// Let the proxy (never the UI) listen on addresses other machines can reach
    #[arg(long)]
    allow_remote: bool,
    /// Open the UI in the browser
    #[arg(long)]
    open: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Serve MCP on stdio, bridged to a running Hermes (--app-addr)
    Mcp,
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
    if let Some(Command::Mcp) = cli.command {
        hermes::mcp::bridge::run(cli.app_addr).await?;
        // A read of stdin may still be blocked on its thread.
        std::process::exit(0);
    }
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
    let url = format!("http://{}/", app.app_addr);
    // Whoever reads this may have stopped listening: that is no reason to fail.
    let _ = writeln!(
        std::io::stdout(),
        "proxy  {}\nui     {url}\nCA     {url}api/ca.pem",
        app.proxy_addr
    );
    if cli.open
        && let Err(e) = hermes::browser::open_ui(app).await
    {
        tracing::warn!("{e:#}");
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = tokio::signal::ctrl_c() => r?,
        _ = term.recv() => {}
    }
    running.shutdown().await;
    // Not left waiting for a name lookup or a search still on its thread.
    std::process::exit(0);
}
