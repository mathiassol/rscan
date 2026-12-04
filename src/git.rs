//! Thin wrappers around the `git` CLI (present on basically every dev box).

use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off", "-c", "color.ui=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    c
}

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git(dir).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn available() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RepoStatus {
    pub branch: String,
    pub detached: bool,
    /// Modified / staged / conflicted entries.
    pub changed: usize,
    pub untracked: usize,
    pub has_upstream: bool,
    pub ahead: u32,
    pub behind: u32,
    pub has_remote: bool,
    pub stashes: usize,
    pub last_commit: u64,
    pub no_commits: bool,
}

impl RepoStatus {
    pub fn dirty(&self) -> bool {
        self.changed + self.untracked > 0
    }
    /// Work that exists only on this machine.
    pub fn at_risk(&self) -> bool {
        self.dirty()
            || self.ahead > 0
            || !self.has_remote
            || self.stashes > 0
            || (self.has_remote && !self.has_upstream && !self.no_commits)
    }
}

pub fn status(dir: &Path) -> Option<RepoStatus> {
    let out = run(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ],
    )?;
    let mut s = RepoStatus::default();
    for line in out.lines() {
        if let Some(h) = line.strip_prefix("# branch.head ") {
            s.detached = h == "(detached)";
            s.branch = h.to_string();
        } else if line.starts_with("# branch.upstream ") {
            s.has_upstream = true;
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut it = ab.split_whitespace();
            s.ahead = it
                .next()
                .and_then(|a| a.trim_start_matches('+').parse().ok())
                .unwrap_or(0);
            s.behind = it
                .next()
                .and_then(|b| b.trim_start_matches('-').parse().ok())
                .unwrap_or(0);
        } else if line.starts_with("# branch.oid (initial)") {
            s.no_commits = true;
        } else if line.starts_with("? ") {
            s.untracked += 1;
        } else if line.starts_with("1 ") || line.starts_with("2 ") || line.starts_with("u ") {
            s.changed += 1;
        }
    }
    // Remotes + stashes: read straight from .git when possible (no extra process).
    let dotgit = dir.join(".git");
    if dotgit.is_dir() {
        s.has_remote =
            std::fs::read_to_string(dotgit.join("config")).is_ok_and(|c| c.contains("[remote \""));
        s.stashes = std::fs::read_to_string(dotgit.join("logs").join("refs").join("stash"))
            .map_or(0, |c| c.lines().count());
    } else {
        s.has_remote = run(dir, &["remote"]).is_some_and(|r| !r.trim().is_empty());
    }
    if !s.no_commits {
        s.last_commit = run(dir, &["log", "-1", "--format=%ct"])
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0);
    }
    Some(s)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RepoFacts {
    pub commits: u64,
    pub first_commit: u64,
    pub contributors: usize,
}

pub fn facts(dir: &Path) -> Option<RepoFacts> {
    let commits = run(dir, &["rev-list", "--count", "HEAD"])?
        .trim()
        .parse()
        .ok()?;
    let first_commit = run(dir, &["log", "--max-parents=0", "--format=%ct", "HEAD"])
        .and_then(|o| o.lines().filter_map(|l| l.trim().parse::<u64>().ok()).min())
        .unwrap_or(0);
    let contributors = run(dir, &["shortlog", "-sne", "HEAD"]).map_or(0, |o| o.lines().count());
    Some(RepoFacts {
        commits,
        first_commit,
        contributors,
    })
}

/// Of the given paths (relative to `repo`, `/`-separated), which contain
/// git-tracked files? A safety net before deleting anything, so it fails
/// *closed*: if git cannot give a definite answer, this returns `Err` and the
/// caller must treat every path as unsafe.
pub fn tracked_among(repo: &Path, rel: &[String]) -> Result<HashSet<String>, String> {
    let has_dotgit = repo.join(".git").exists();
    if rel.is_empty() {
        return Ok(HashSet::new());
    }
    if !available() {
        return if has_dotgit {
            Err("git is not installed, can't verify nothing is committed".into())
        } else {
            Ok(HashSet::new())
        };
    }
    let mut hit = HashSet::new();
    // Batches keep us far below command-line length limits (32K on Windows).
    for chunk in rel.chunks(64) {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "--literal-pathspecs",
                "-c",
                "core.quotepath=off",
                "ls-files",
                "-z",
                "--",
            ])
            .args(chunk)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("could not run git: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // Outside any repository nothing can be tracked — but only trust
            // that when there is no .git here.
            if !has_dotgit && err.to_lowercase().contains("not a git repository") {
                return Ok(HashSet::new());
            }
            return Err(if err.is_empty() {
                "git ls-files failed".into()
            } else {
                err
            });
        }
        for f in out.stdout.split(|b| *b == 0).filter(|f| !f.is_empty()) {
            let f = String::from_utf8_lossy(f);
            for r in chunk {
                if f == r.as_str() || (f.starts_with(r.as_str()) && f[r.len()..].starts_with('/')) {
                    hit.insert(r.clone());
                }
            }
        }
    }
    Ok(hit)
}
