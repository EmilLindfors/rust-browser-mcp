//! A browser for an MCP agent. It reaches only the sites it was given, and
//! asks a person before it submits anything.

mod ask;
mod browser;
mod http;
mod proxy;
mod server;
mod sites;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use rmcp::ServiceExt;
use tokio::io::AsyncReadExt;

use browser::{Browser, Settings};
use proxy::Proxy;
use server::BrowserServer;
use sites::{Site, Sites};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(flatten)]
    options: Options,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open a window on a profile, for a person to sign in to a site
    SignIn {
        /// The page to open
        url: String,
    },
}

#[derive(Args)]
struct Options {
    /// A site the browser may reach: example.com, *.example.com, localhost:3000
    /// or *. Repeat it for each. A wildcard reaches public addresses alone
    #[arg(long, global = true, value_name = "SITE")]
    allow: Vec<Site>,

    /// A site where nobody is asked before a button is pressed, written as for
    /// --allow. Use * to never ask
    #[arg(long, global = true, value_name = "SITE")]
    no_ask: Vec<Site>,

    /// Keep cookies and sign-ins under this name. Without it nothing is kept
    #[arg(long, global = true)]
    profile: Option<String>,

    /// Serve MCP over HTTP at this loopback address, not over stdio. The token
    /// that callers must send is read from BROWSER_MCP_TOKEN
    #[arg(long, global = true, value_name = "ADDRESS")]
    http: Option<SocketAddr>,

    /// Show the browser's window
    #[arg(long, global = true)]
    headed: bool,

    /// The Chrome to run. agent-browser finds one when this is left out
    #[arg(long, global = true, value_name = "PATH")]
    chrome: Option<PathBuf>,

    /// One more argument for Chrome, as in --chrome-arg=--no-sandbox
    #[arg(
        long,
        global = true,
        value_name = "ARGUMENT",
        allow_hyphen_values = true
    )]
    chrome_arg: Vec<String>,

    /// The agent-browser program
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        default_value = "agent-browser"
    )]
    agent_browser: PathBuf,

    /// Where profiles are kept
    #[arg(long, global = true, value_name = "PATH")]
    data_dir: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let ended = runtime.block_on(run());
    // A read of stdin cannot be called off, and would hold the exit up until
    // the client says one more thing.
    runtime.shutdown_background();
    ended
}

async fn run() -> anyhow::Result<()> {
    // Stdout carries MCP.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,rust_browser_mcp=info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    let Cli { options, command } = Cli::parse();
    if options.allow.is_empty() {
        bail!("name at least one site with --allow. The browser reaches no other");
    }
    let signing_in = command.is_some();
    if signing_in && options.profile.is_none() {
        bail!("name the profile to sign in to with --profile");
    }
    // Before the browser, so that a missing token is not found out late.
    let door = options.http.map(http::Door::new).transpose()?;
    let settings = Settings {
        agent_browser: options.agent_browser,
        chrome: options.chrome,
        chrome_args: options.chrome_arg,
        profile: options.profile,
        data_dir: match options.data_dir {
            Some(dir) => std::path::absolute(dir)?,
            None => default_data_dir()?,
        },
        headed: options.headed || signing_in,
    };
    let proxy = Proxy::start(Sites::new(options.allow))
        .await
        .context("could not start the browser's proxy")?;
    let browser = Arc::new(Browser::new(settings, proxy).await?);

    let served = match command {
        Some(Command::SignIn { url }) => sign_in(&browser, &url).await,
        None => {
            let server = BrowserServer::new(browser.clone(), Sites::new(options.no_ask));
            tokio::select! {
                served = serve(server, door) => served,
                () = told_to_stop() => Ok(()),
            }
        }
    };
    browser.close().await;
    served
}

async fn serve(server: BrowserServer, door: Option<http::Door>) -> anyhow::Result<()> {
    match door {
        Some(door) => door.serve(server).await,
        None => {
            server
                .serve(rmcp::transport::stdio())
                .await?
                .waiting()
                .await?;
            Ok(())
        }
    }
}

async fn sign_in(browser: &Browser, url: &str) -> anyhow::Result<()> {
    if let Err(e) = browser.run(&["open", "--", url]).await {
        bail!("the page did not open: {e}");
    }
    eprintln!("Sign in in the window. Press Enter here when you are done.");
    let mut stdin = tokio::io::stdin();
    tokio::select! {
        _ = stdin.read_u8() => {}
        () = told_to_stop() => {}
    }
    let refused = browser.proxy.take_refused();
    if !refused.is_empty() {
        eprintln!(
            "These were not on the site list and did not load: {}",
            refused.join(", ")
        );
    }
    Ok(())
}

async fn told_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn default_data_dir() -> anyhow::Result<PathBuf> {
    let from = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    from("XDG_DATA_HOME")
        .or_else(|| from("LOCALAPPDATA"))
        .or_else(|| from("HOME").map(|home| home.join(".local/share")))
        .map(|dir| dir.join("rust-browser-mcp"))
        .context("could not tell where to keep profiles. Give a folder with --data-dir")
}
