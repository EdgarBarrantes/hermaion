use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use hermaion::{Config, Hermaion};

/// Local intercepting proxy for web security study.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Project (history, scope, rules, settings)
    #[arg(long, global = true, default_value = "default")]
    project: String,
    /// Where the CA and projects are kept [default: ~/.local/share/hermaion]
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[arg(long, global = true, default_value = "127.0.0.1:9080")]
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
    /// Serve MCP on stdio, bridged to a running Hermaion (--app-addr)
    Mcp,
    /// Start Hermaion with the practice lab, and open the OWASP Top 10 course (needs Node.js 24)
    Learn {
        /// Open no windows; print the addresses only
        #[arg(long)]
        no_browser: bool,
    },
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
        hermaion::mcp::bridge::run(cli.app_addr).await?;
        // A read of stdin may still be blocked on its thread.
        std::process::exit(0);
    }
    let learn = match cli.command {
        Some(Command::Learn { no_browser }) => Some(!no_browser),
        _ => None,
    };
    if learn.is_some() {
        // Before anything is started or written.
        hermaion::lab::check_node("node").await?;
    }
    let data_dir = cli
        .data_dir
        .or_else(hermaion::default_data_dir)
        .context("set --data-dir: HOME is not set")?;
    let running = Hermaion::start(Config {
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
    let lab = match learn {
        None => None,
        Some(windows) => {
            let lab = hermaion::lab::start(&app.data_dir, hermaion::lab::PORTS)
                .await
                .context("starting the practice lab")?;
            let course = format!("http://127.0.0.1:{}/learn", lab.http);
            let _ = writeln!(
                std::io::stdout(),
                "course {course}\n\nCtrl-C stops all of it."
            );
            if windows && let Err(e) = hermaion::browser::launch(app, Some(&course)).await {
                tracing::warn!("the course did not open ({e}); open {course} yourself");
            }
            Some(lab)
        }
    };
    if (cli.open || learn == Some(true))
        && let Err(e) = hermaion::browser::open_ui(app).await
    {
        tracing::warn!("{e:#}");
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    // The terminal window was closed. Under nohup it is ignored, and has to stay so.
    let mut hangup = if hangup_ignored() {
        None
    } else {
        Some(tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::hangup(),
        )?)
    };
    tokio::select! {
        r = tokio::signal::ctrl_c() => r?,
        _ = term.recv() => {}
        _ = async { hangup.as_mut().unwrap().recv().await }, if hangup.is_some() => {}
    }
    if let Some(lab) = lab {
        lab.stop().await;
    }
    running.shutdown().await;
    // Not left waiting for a name lookup or a search still on its thread.
    std::process::exit(0);
}

/// Whether this process was started with SIGHUP (signal 1, the lowest bit) ignored.
fn hangup_ignored() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let mask = s.lines().find_map(|l| l.strip_prefix("SigIgn:"))?;
            u64::from_str_radix(mask.trim(), 16).ok()
        })
        .is_some_and(|mask| mask & 1 == 1)
}
