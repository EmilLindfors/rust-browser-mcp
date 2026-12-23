//! One browser, driven through the `agent-browser` command line.
//!
//! agent-browser keeps a daemon per session, so each command here is a short
//! process that talks to a browser that stays open.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{File, TryLockError},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;

use crate::proxy::Proxy;

const COMMAND_WAIT: Duration = Duration::from_secs(45);
/// How long a page may take to load. A page that shows a dialog while it
/// loads takes all of it, because nothing else runs until then.
const LOAD_WAIT_MS: &str = "15000";
const STATUS_WAIT: Duration = Duration::from_secs(5);
const MAX_ERROR: usize = 600;

/// What a child process may see of this one's environment. An agent-browser
/// or proxy variable set for something else must not change this browser.
const ENVIRONMENT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "LC_ALL",
    "TZ",
    "TMPDIR",
    "TEMP",
    "TMP",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "SYSTEMROOT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
];

#[derive(Debug, Clone)]
pub struct Settings {
    pub agent_browser: PathBuf,
    pub chrome: Option<PathBuf>,
    pub chrome_args: Vec<String>,
    /// A name for the sign-ins and cookies to keep. None keeps nothing.
    pub profile: Option<String>,
    pub data_dir: PathBuf,
    pub headed: bool,
}

pub struct Browser {
    settings: Settings,
    session: String,
    profile_dir: Option<PathBuf>,
    /// Held for as long as the profile is in use. Chrome damages a profile
    /// that two of it write to.
    _lock: Option<File>,
    scratch: tempfile::TempDir,
    pub proxy: Proxy,
}

#[derive(Debug)]
pub enum Failure {
    /// The command ran and says why it did not work. Can quote the page.
    Said(String),
    /// The command gave no answer in time. The page may be stuck.
    NoAnswer,
    /// agent-browser itself could not be run.
    Broken(String),
}

impl Failure {
    /// Whether the page came, but had not finished loading in time.
    pub fn is_unfinished_load(&self) -> bool {
        matches!(self, Self::Said(why) if why.contains("waiting for load state"))
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Said(why) => write!(f, "{why}"),
            Self::NoAnswer => write!(
                f,
                "the browser did not answer in time. Look at the page again before trying once more"
            ),
            Self::Broken(why) => write!(f, "the browser could not be run: {why}"),
        }
    }
}

#[derive(Debug, Deserialize)]
struct Reply {
    success: bool,
    #[serde(default)]
    data: Value,
    error: Option<Value>,
    warning: Option<String>,
}

/// What a command answered.
#[derive(Debug, Default)]
pub struct Answer {
    pub data: Value,
    pub warning: Option<String>,
}

impl Answer {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.data.get(key)?.as_str()
    }
}

/// An element as the accessibility tree names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Element {
    pub role: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug)]
pub struct Snapshot {
    pub url: String,
    pub text: String,
    pub elements: HashMap<String, Element>,
}

/// A dialog the page holds everything up with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub kind: String,
    pub message: String,
}

impl Browser {
    pub async fn new(settings: Settings, proxy: Proxy) -> anyhow::Result<Self> {
        let (session, profile_dir, lock) = match &settings.profile {
            Some(name) => {
                check_profile_name(name)?;
                let profiles = settings.data_dir.join("profiles");
                let dir = profiles.join(name);
                private_dir(&dir)?;
                let lock = lock(&profiles.join(format!("{name}.lock")), name)?;
                (format!("profile-{name}"), Some(dir), Some(lock))
            }
            None => (
                format!("once-{}", uuid::Uuid::new_v4().simple()),
                None,
                None,
            ),
        };
        let scratch = tempfile::Builder::new()
            .prefix("rust-browser-mcp-")
            .tempdir()?;
        // Loaded in place of the user's own agent-browser config, which can
        // name another browser, profile or proxy.
        std::fs::write(scratch.path().join("agent-browser.json"), "{}")?;
        let browser = Self {
            settings,
            session,
            profile_dir,
            _lock: lock,
            scratch,
            proxy,
        };
        browser.check_installed().await?;
        // A server that was killed leaves its browser running, holding the
        // profile and pointed at a proxy that is gone. The lock is ours, so
        // nobody else is using it.
        if browser.profile_dir.is_some() {
            browser.close().await;
        }
        Ok(browser)
    }

    async fn check_installed(&self) -> anyhow::Result<()> {
        let path = &self.settings.agent_browser;
        let output = Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .await
            .with_context(|| {
                format!(
                    "`{}` could not be run. Install it with `npm install -g agent-browser`, \
                     or give its path with --agent-browser",
                    path.display()
                )
            })?;
        if !output.status.success() {
            bail!("`{} --version` failed", path.display());
        }
        let version = String::from_utf8_lossy(&output.stdout);
        tracing::info!("using {}", version.trim());
        Ok(())
    }

    /// The options that say which browser this is. They go on every command:
    /// one that found the browser gone would start another, and without
    /// these that one would have no proxy and so no site list.
    fn launch_options(&self) -> Vec<OsString> {
        let mut chrome_args = self.settings.chrome_args.clone();
        chrome_args.extend([
            // Names are looked up by the proxy, where they are checked.
            "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_string(),
            // WebRTC would otherwise go around the proxy.
            "--webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
        ]);
        let mut options: Vec<OsString> = vec![
            "--config".into(),
            self.scratch.path().join("agent-browser.json").into(),
            "--namespace".into(),
            "rust-browser-mcp".into(),
            "--session".into(),
            (&self.session).into(),
            "--json".into(),
            "--no-webmcp".into(),
            "--proxy".into(),
            self.proxy.url().into(),
            // Chrome goes straight to loopback unless told not to.
            "--proxy-bypass".into(),
            "<-loopback>".into(),
            "--args".into(),
            chrome_args.join("\n").into(),
        ];
        if let Some(chrome) = &self.settings.chrome {
            options.extend(["--executable-path".into(), chrome.into()]);
        }
        if let Some(dir) = &self.profile_dir {
            options.extend(["--profile".into(), dir.into()]);
        }
        if self.settings.headed {
            options.push("--headed".into());
        }
        options
    }

    async fn run_within(&self, args: &[&str], wait: Duration) -> Result<Answer, Failure> {
        let mut command = Command::new(&self.settings.agent_browser);
        command
            .env_clear()
            .envs(
                ENVIRONMENT
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            .env("AGENT_BROWSER_NO_VERSION_CHECK", "1")
            .env("AGENT_BROWSER_DEFAULT_TIMEOUT", LOAD_WAIT_MS)
            .current_dir(self.scratch.path())
            .args(self.launch_options())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        tracing::debug!("agent-browser {}", args.first().unwrap_or(&""));
        let output = tokio::time::timeout(wait, command.output())
            .await
            .map_err(|_| Failure::NoAnswer)?
            .map_err(|e| Failure::Broken(e.to_string()))?;
        let reply: Reply = serde_json::from_slice(&output.stdout).map_err(|_| {
            let said = String::from_utf8_lossy(&output.stderr);
            Failure::Broken(shorten(said.trim(), MAX_ERROR))
        })?;
        if !reply.success {
            let why = match reply.error {
                Some(Value::String(why)) => why,
                Some(other) => other.to_string(),
                None => "agent-browser gave no reason".to_string(),
            };
            return Err(Failure::Said(shorten(&why, MAX_ERROR)));
        }
        Ok(Answer {
            data: reply.data,
            warning: reply.warning,
        })
    }

    pub async fn run(&self, args: &[&str]) -> Result<Answer, Failure> {
        self.run_within(args, COMMAND_WAIT).await
    }

    /// The dialog that holds the page up, if one does. Everything but
    /// answering it waits until it is answered, so this is asked first.
    pub async fn dialog(&self) -> Result<Option<Dialog>, Failure> {
        let answer = self.run_within(&["dialog", "status"], STATUS_WAIT).await?;
        if answer.data.get("hasDialog").and_then(Value::as_bool) != Some(true) {
            return Ok(None);
        }
        Ok(Some(Dialog {
            kind: answer.text("type").unwrap_or("dialog").to_string(),
            message: answer.text("message").unwrap_or_default().to_string(),
        }))
    }

    pub async fn snapshot(&self, extra: &[&str]) -> Result<Snapshot, Failure> {
        let mut args = vec!["snapshot", "--compact", "--urls"];
        args.extend(extra);
        let answer = self.run(&args).await?;
        let elements = answer
            .data
            .get("refs")
            .cloned()
            .and_then(|refs| serde_json::from_value(refs).ok())
            .unwrap_or_default();
        Ok(Snapshot {
            url: answer.text("origin").unwrap_or_default().to_string(),
            text: answer.text("snapshot").unwrap_or_default().to_string(),
            elements,
        })
    }

    pub async fn url(&self) -> Result<String, Failure> {
        let answer = self.run(&["get", "url"]).await?;
        Ok(answer.text("url").unwrap_or_default().to_string())
    }

    pub async fn title(&self) -> Result<String, Failure> {
        let answer = self.run(&["get", "title"]).await?;
        Ok(answer.text("title").unwrap_or_default().to_string())
    }

    pub async fn attribute(&self, element: &str, name: &str) -> Result<Option<String>, Failure> {
        let answer = self.run(&["get", "attr", element, name]).await?;
        Ok(answer.text("value").map(str::to_string))
    }

    pub async fn value(&self, element: &str) -> Result<String, Failure> {
        let answer = self.run(&["get", "value", element]).await?;
        Ok(answer.text("value").unwrap_or_default().to_string())
    }

    /// A picture of the page, as JPEG.
    pub async fn screenshot(&self, whole_page: bool) -> Result<Vec<u8>, Failure> {
        let path = self.scratch.path().join("page.jpg");
        let broken = |e: std::io::Error| Failure::Broken(e.to_string());
        let mut args = vec!["screenshot", "--screenshot-format", "jpeg"];
        args.extend(["--screenshot-quality", "80"]);
        if whole_page {
            args.push("--full");
        }
        let Some(name) = path.to_str() else {
            return Err(Failure::Broken(
                "the scratch folder's name is not UTF-8".into(),
            ));
        };
        args.push(name);
        self.run(&args).await?;
        let bytes = tokio::fs::read(&path).await.map_err(broken)?;
        tokio::fs::remove_file(&path).await.map_err(broken)?;
        Ok(bytes)
    }

    /// Close this session's browser and no other.
    pub async fn close(&self) {
        if let Err(e) = self.run_within(&["close"], Duration::from_secs(15)).await {
            tracing::warn!("the browser did not close: {e}");
        }
    }
}

/// Cut `text` at `most` characters, and say so.
pub fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

fn check_profile_name(name: &str) -> anyhow::Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.len() > 40 || !name.chars().all(plain) {
        bail!("a profile name is 1 to 40 letters, digits, `-` or `_`, and {name:?} is not");
    }
    Ok(())
}

/// A folder only this user can read. It holds sign-ins.
fn private_dir(dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("could not make the profile folder {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn lock(path: &Path, name: &str) -> anyhow::Result<File> {
    let file = File::create(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            bail!("the profile `{name}` is in use by another rust-browser-mcp")
        }
        Err(TryLockError::Error(e)) => Err(e).context("could not lock the profile"),
    }
}
