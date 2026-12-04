//! Parallel tree walkers built on [`crate::fsx::read_dir`] + rayon work stealing.
//! Links/junctions are never followed.

use crate::fsx::{self, Kind, Listing};
use crate::rules::{self, Rule};
use crate::ui::Counter;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

// ── plain directory totals ──────────────────────────────────────────────

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    pub newest: u64,
}

impl Stats {
    pub fn merge(mut self, o: Stats) -> Stats {
        self.bytes += o.bytes;
        self.files += o.files;
        self.dirs += o.dirs;
        self.newest = self.newest.max(o.newest);
        self
    }
}

pub fn dir_stats(path: &Path, c: Option<&Counter>) -> Stats {
    let Ok(entries) = fsx::read_dir(path, true) else {
        if let Some(c) = c {
            c.errors.fetch_add(1, Relaxed);
        }
        return Stats::default();
    };
    let mut s = Stats {
        dirs: 1,
        ..Default::default()
    };
    let mut subdirs = Vec::new();
    for e in &entries {
        match e.kind {
            Kind::File => {
                s.bytes += e.size;
                s.files += 1;
                s.newest = s.newest.max(e.mtime);
            }
            Kind::Dir => subdirs.push(path.join(&e.name)),
            _ => {}
        }
    }
    if let Some(c) = c {
        c.files.fetch_add(s.files, Relaxed);
        c.bytes.fetch_add(s.bytes, Relaxed);
        c.dirs.fetch_add(1, Relaxed);
    }
    subdirs
        .par_iter()
        .map(|d| dir_stats(d, c))
        .reduce(Stats::default, Stats::merge)
        .merge(s)
}

// ── project discovery ───────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Project {
    pub name: String,
    /// Display name; disambiguated with parent folders when names collide.
    pub label: String,
    pub path: PathBuf,
    pub kinds: Vec<&'static str>,
    pub git: bool,
}

pub struct DiscoverOpts<'a> {
    pub max_depth: usize,
    pub skip: &'a [String],
}

pub fn discover(roots: &[PathBuf], opts: &DiscoverOpts, c: Option<&Counter>) -> Vec<Project> {
    let home = dirs::home_dir();
    let mut out: Vec<Project> = roots
        .par_iter()
        .flat_map(|r| {
            let is_home = home.as_deref() == Some(r.as_path());
            discover_rec(r, 0, is_home, opts, c)
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    // Drop projects nested inside another found project (overlapping roots).
    let mut keep: Vec<Project> = Vec::with_capacity(out.len());
    for p in out {
        if !keep
            .last()
            .is_some_and(|k| p.path.starts_with(&k.path) && p.path != k.path)
        {
            keep.push(p);
        }
    }
    keep.sort_by_key(|p| p.name.to_lowercase());
    disambiguate(&mut keep);
    keep
}

/// `ENGINE`, `ENGINE` → `ENGINE (orca\projects)`, `ENGINE (Documents\Projects)`
fn disambiguate(projects: &mut [Project]) {
    use std::collections::HashMap;
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, p) in projects.iter().enumerate() {
        groups.entry(p.name.to_lowercase()).or_default().push(i);
    }
    for idx in groups.values().filter(|g| g.len() > 1) {
        let suffix = |i: usize, k: usize| -> String {
            let parents: Vec<String> = projects[i]
                .path
                .parent()
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            parents[parents.len().saturating_sub(k)..].join(std::path::MAIN_SEPARATOR_STR)
        };
        for k in 1..=4 {
            let s: Vec<String> = idx.iter().map(|&i| suffix(i, k)).collect();
            let mut lower: Vec<String> = s.iter().map(|x| x.to_lowercase()).collect();
            lower.sort();
            lower.dedup();
            if lower.len() == s.len() || k == 4 {
                for (&i, sfx) in idx.iter().zip(s) {
                    projects[i].label = format!("{} ({sfx})", projects[i].name);
                }
                break;
            }
        }
    }
}

fn discover_rec(
    dir: &Path,
    depth: usize,
    is_home: bool,
    opts: &DiscoverOpts,
    c: Option<&Counter>,
) -> Vec<Project> {
    let Ok(entries) = fsx::read_dir(dir, false) else {
        return Vec::new();
    };
    if let Some(c) = c {
        c.dirs.fetch_add(1, Relaxed);
    }
    let listing = Listing::new(&entries);
    // A home folder is never itself a project (stray package.json / .git there
    // would otherwise hide every project below it).
    if !is_home && let Some(kinds) = rules::detect_project(&listing) {
        if let Some(c) = c {
            c.found.fetch_add(1, Relaxed);
        }
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());
        return vec![Project {
            label: name.clone(),
            name,
            path: dir.to_path_buf(),
            git: listing.has(".git"),
            kinds,
        }];
    }
    if depth >= opts.max_depth {
        return Vec::new();
    }
    entries
        .par_iter()
        .filter(|e| e.kind == Kind::Dir && !e.cloud)
        .filter(|e| {
            let n = e.name_str();
            !n.is_empty()
                && !rules::skip_while_searching(n, is_home)
                && !opts.skip.iter().any(|s| s.eq_ignore_ascii_case(n))
        })
        .flat_map(|e| discover_rec(&dir.join(&e.name), depth + 1, false, opts, c))
        .collect()
}

// ── project analysis ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Artifact {
    pub path: PathBuf,
    pub rule: &'static Rule,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Default, Clone)]
pub struct Analysis {
    /// Everything, including artifacts and .git.
    pub bytes: u64,
    pub files: u64,
    /// Newest source file (excludes artifacts and .git) = "last worked on".
    pub newest: u64,
    pub git_bytes: u64,
    pub artifacts: Vec<Artifact>,
}

impl Analysis {
    fn merge(mut self, o: Analysis) -> Analysis {
        self.bytes += o.bytes;
        self.files += o.files;
        self.newest = self.newest.max(o.newest);
        self.git_bytes += o.git_bytes;
        self.artifacts.extend(o.artifacts);
        self
    }
    pub fn reclaimable(&self) -> u64 {
        self.artifacts.iter().map(|a| a.bytes).sum()
    }
}

pub fn analyze(root: &Path, c: Option<&Counter>) -> Analysis {
    analyze_rec(root, true, c)
}

fn artifact(path: PathBuf, rule: &'static Rule, c: Option<&Counter>) -> Analysis {
    let s = dir_stats(&path, c);
    Analysis {
        bytes: s.bytes,
        files: s.files,
        artifacts: vec![Artifact {
            path,
            rule,
            bytes: s.bytes,
            files: s.files,
        }],
        ..Default::default()
    }
}

fn analyze_rec(root: &Path, is_root: bool, c: Option<&Counter>) -> Analysis {
    let Ok(entries) = fsx::read_dir(root, true) else {
        return Analysis::default();
    };
    let listing = Listing::new(&entries);
    // Content rules: this folder itself proves it's a build tree / venv.
    if !is_root && let Some(rule) = rules::match_content(&listing, root) {
        return artifact(root.to_path_buf(), rule, c);
    }
    let mut a = Analysis::default();
    let mut work: Vec<(PathBuf, Option<&'static Rule>, bool)> = Vec::new();
    for e in &entries {
        match e.kind {
            Kind::File => {
                a.bytes += e.size;
                a.files += 1;
                a.newest = a.newest.max(e.mtime);
            }
            Kind::Dir => {
                let name = e.name_str();
                let path = root.join(&e.name);
                if name == ".git" {
                    work.push((path, None, true));
                    continue;
                }
                let rule = if rules::maybe_artifact(name) {
                    rules::match_name(name, &listing)
                } else {
                    None
                };
                work.push((path, rule, false));
            }
            _ => {}
        }
    }
    if let Some(c) = c {
        c.files.fetch_add(a.files, Relaxed);
        c.bytes.fetch_add(a.bytes, Relaxed);
    }
    work.into_par_iter()
        .map(|(path, rule, is_git)| {
            if is_git {
                let s = dir_stats(&path, c);
                Analysis {
                    bytes: s.bytes,
                    files: s.files,
                    git_bytes: s.bytes,
                    ..Default::default()
                }
            } else if let Some(rule) = rule {
                artifact(path, rule, c)
            } else {
                analyze_rec(&path, false, c)
            }
        })
        .reduce(Analysis::default, Analysis::merge)
        .merge(a)
}

/// Discover + analyze in one go, preserving project order.
pub fn analyze_all(projects: &[Project], c: Option<&Counter>) -> Vec<Analysis> {
    projects.par_iter().map(|p| analyze(&p.path, c)).collect()
}
