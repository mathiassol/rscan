//! Self-update and the "new version available" notice.
//!
//! * `rscan update` checks GitHub's latest release and, if newer, downloads the
//!   binary for this platform, verifies its SHA-256 and swaps it in place
//!   (works on Windows too, where a running .exe can't simply be overwritten).
//! * Passive notice: at most once a day a *detached* background process asks
//!   GitHub for the latest version and caches it — commands never wait on the
//!   network. When a newer version is cached, one line is printed after a
//!   command: once per new version, then at most weekly as a reminder.
//!   Never shown for JSON output, pipes, CI, or `rscan path`.
//!   Opt out: `update_check = false` in config or `RSCAN_NO_UPDATE_CHECK=1`.
//!
//! HTTP goes through the system `curl` (built into Windows 10+, macOS and
//! virtually every Linux), so proxies and certificates behave like the rest of
//! the system and rscan ships without a TLS stack.

use crate::config::{Config, data_dir};
use crate::ui;
use anyhow::{Context, Result, bail};
use console::{Term, style};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const REPO: &str = "mathiassol/rscan";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_EVERY: u64 = 24 * 3600;
/// After a failed/aborted background check (offline, closed terminal…), retry this soon.
const RETRY_EVERY: u64 = 3600;
const REMIND_EVERY: u64 = 7 * 24 * 3600;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Last *successful* check.
    last_check: u64,
    /// Last time a background check was started.
    last_attempt: u64,
    latest: Option<String>,
    notified_version: Option<String>,
    notified_at: u64,
}

fn state_path() -> PathBuf {
    data_dir().join("update.json")
}

impl State {
    fn load() -> Self {
        std::fs::read_to_string(state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn save(&self) {
        let p = state_path();
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string(self) {
            let _ = std::fs::write(p, s);
        }
    }
}

// ── versions ────────────────────────────────────────────────────────────

fn parse(v: &str) -> (u64, u64, u64, bool) {
    let v = v.trim().trim_start_matches('v');
    let (core, pre) = match v.split_once('-') {
        Some((c, _)) => (c, true),
        None => (v, false),
    };
    let mut it = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        pre,
    )
}

/// Is `candidate` a newer version than `current`? (a pre-release sorts before its release)
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (a, b) = (parse(candidate), parse(current));
    ((a.0, a.1, a.2), !a.3) > ((b.0, b.1, b.2), !b.3)
}

// ── http (system curl, wget fallback) ──────────────────────────────────

fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn http_get(url: &str, timeout_secs: u32) -> Result<Vec<u8>> {
    let ua = format!("User-Agent: rscan/{VERSION}");
    let out = hidden(
        Command::new("curl")
            .args([
                "-fsSL",
                "--max-time",
                &timeout_secs.to_string(),
                "-H",
                &ua,
                url,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::piped()),
    )
    .output();
    match out {
        Ok(o) if o.status.success() => return Ok(o.stdout),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            bail!("download failed: {url} ({err})");
        }
        Err(_) => {}
    }
    // No curl on PATH – try wget (minimal Linux images).
    let o = Command::new("wget")
        .args(["-qO-", "--timeout", &timeout_secs.to_string(), url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("neither curl nor wget is available to reach GitHub")?;
    if !o.status.success() {
        bail!("download failed: {url}");
    }
    Ok(o.stdout)
}

/// Latest released version (without the leading `v`).
pub fn fetch_latest(timeout_secs: u32) -> Result<String> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let body = http_get(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        timeout_secs,
    )?;
    let r: Release = serde_json::from_slice(&body).context("unexpected response from GitHub")?;
    Ok(r.tag_name.trim_start_matches('v').to_string())
}

/// Release asset holding the bare binary for this machine.
fn asset_name() -> Option<String> {
    let arch = match std::env::consts::ARCH {
        a @ ("x86_64" | "aarch64") => a,
        _ => return None,
    };
    Some(match std::env::consts::OS {
        "windows" => format!("rscan-{arch}-pc-windows-msvc.exe"),
        "linux" => format!("rscan-{arch}-unknown-linux-musl"),
        "macos" => format!("rscan-{arch}-apple-darwin"),
        _ => return None,
    })
}

// ── `rscan update` ─────────────────────────────────────────────────────

pub fn run(check_only: bool, json: bool) -> Result<()> {
    let sp = ui::Spinner::start("Checking GitHub for updates", None, ui::SpinMode::Plain);
    let latest = fetch_latest(15);
    sp.finish();
    let latest = latest?;
    let mut st = State::load();
    st.last_check = ui::now_secs();
    st.latest = Some(latest.clone());
    st.save();
    let newer = is_newer(&latest, VERSION);

    if json {
        println!(
            "{}",
            serde_json::json!({ "current": VERSION, "latest": latest, "update_available": newer })
        );
        if check_only || !newer {
            return Ok(());
        }
    }
    if !newer {
        if !json {
            println!(
                "  {} rscan {VERSION} is the latest version.",
                style("✓").green().bold()
            );
        }
        return Ok(());
    }
    if check_only {
        println!(
            "  {} Update available: {} → {}",
            style("↑").cyan().bold(),
            style(VERSION).dim(),
            style(&latest).green().bold()
        );
        ui::hint(&format!("Install it with {}", ui::cmd("rscan update")));
        return Ok(());
    }

    let asset =
        asset_name().context("no prebuilt binary for this platform; reinstall with cargo")?;
    let base = format!("https://github.com/{REPO}/releases/download/v{latest}");
    let sp = ui::Spinner::start(
        &format!("Downloading rscan {latest}"),
        None,
        ui::SpinMode::Plain,
    );
    let bin = http_get(&format!("{base}/{asset}"), 300);
    let sum = http_get(&format!("{base}/{asset}.sha256"), 30);
    sp.finish();
    let (bin, sum) = (bin?, sum?);

    let expected = String::from_utf8_lossy(&sum)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let actual = format!("{:x}", Sha256::digest(&bin));
    if expected.len() != 64 || expected != actual {
        bail!("checksum mismatch for {asset} — update aborted, nothing was changed");
    }

    let exe = std::env::current_exe().context("can't locate the running rscan binary")?;
    let tmp = exe.with_file_name(format!(".rscan-update-{}", std::process::id()));
    std::fs::write(&tmp, &bin).with_context(|| permission_hint(&exe))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    let swapped = self_replace::self_replace(&tmp);
    let _ = std::fs::remove_file(&tmp);
    swapped.with_context(|| permission_hint(&exe))?;

    let mut st = State::load();
    st.notified_version = Some(latest.clone());
    st.save();
    if json {
        return Ok(());
    }
    println!(
        "  {} Updated rscan {} → {}",
        style("✓").green().bold(),
        style(VERSION).dim(),
        style(&latest).green().bold()
    );
    println!(
        "  {}",
        style(format!(
            "What's new: https://github.com/{REPO}/releases/tag/v{latest}"
        ))
        .dim()
    );
    Ok(())
}

fn permission_hint(exe: &Path) -> String {
    format!(
        "could not replace {} (no write permission?) — re-run the install command or use sudo",
        exe.display()
    )
}

// ── passive notice ──────────────────────────────────────────────────────

fn enabled(cfg: &Config) -> bool {
    cfg.update_check
        && std::env::var_os("RSCAN_NO_UPDATE_CHECK").is_none()
        && std::env::var_os("CI").is_none()
        && Term::stderr().is_term()
}

/// Kick off a background version check if the last one is older than a day.
/// Returns immediately; the detached `rscan __update-check` writes the cache.
pub fn background_check(cfg: &Config) {
    if !enabled(cfg) {
        return;
    }
    let mut st = State::load();
    let now = ui::now_secs();
    if now.saturating_sub(st.last_check) < CHECK_EVERY
        || now.saturating_sub(st.last_attempt) < RETRY_EVERY
    {
        return;
    }
    // Claim the attempt first so parallel invocations don't all spawn a check.
    st.last_attempt = now;
    st.save();
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = Command::new(exe);
        cmd.arg("__update-check")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // own hidden console + process group: survives the parent, ignores its Ctrl+C
            cmd.creation_flags(0x0800_0000 | 0x0000_0200);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // own process group: not hit by the terminal's SIGHUP/SIGINT when the
            // command (or the terminal) finishes before the check does
            cmd.process_group(0);
        }
        let _ = cmd.spawn();
    }
}

/// The detached half of [`background_check`].
pub fn background_worker() {
    if let Ok(latest) = fetch_latest(10) {
        let mut st = State::load();
        st.latest = Some(latest);
        st.last_check = ui::now_secs();
        st.save();
    }
}

/// After a command: mention a newer version — once per version, then weekly.
pub fn notify(cfg: &Config) {
    if !enabled(cfg) {
        return;
    }
    let mut st = State::load();
    let Some(latest) = st.latest.clone() else {
        return;
    };
    if !is_newer(&latest, VERSION) {
        return;
    }
    let now = ui::now_secs();
    let already = st.notified_version.as_deref() == Some(latest.as_str());
    if already && now.saturating_sub(st.notified_at) < REMIND_EVERY {
        return;
    }
    eprintln!(
        "  {} rscan {} is available (you have {}) — run {}",
        style("↑").cyan().bold(),
        style(&latest).green().bold(),
        VERSION,
        ui::cmd("rscan update")
    );
    eprintln!();
    st.notified_version = Some(latest);
    st.notified_at = now;
    st.save();
}

#[cfg(test)]
mod tests {
    use super::is_newer;
    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("0.2.0", "0.2.0-beta.1"));
        assert!(!is_newer("0.2.0-beta.1", "0.2.0"));
    }
}
