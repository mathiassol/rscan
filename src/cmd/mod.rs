pub mod clean;
pub mod clean_tui;
pub mod dupes;
pub mod misc;
pub mod overview;
pub mod projects;
pub mod scan;
pub mod size;
pub mod stale;
pub mod status;

use crate::config::{Cache, CachedProject, Config, normalize};
use crate::ui::{self, Counter, SpinMode, Spinner};
use crate::walk::{self, Analysis, DiscoverOpts, Project};
use anyhow::{Result, bail};
use std::path::PathBuf;

pub struct Ctx {
    pub cfg: Config,
    pub roots: Vec<PathBuf>,
    pub json: bool,
    pub custom_roots: bool,
}

impl Ctx {
    pub fn new(cfg: Config, cli_roots: &[PathBuf], json: bool) -> Self {
        let roots = cfg.roots(cli_roots);
        Self {
            custom_roots: !cli_roots.is_empty(),
            cfg,
            roots,
            json,
        }
    }

    pub fn roots_label(&self) -> String {
        self.roots
            .iter()
            .map(|r| ui::short_path(r))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Find all projects under the effective roots (and refresh the name cache).
    pub fn discover(&self) -> Vec<Project> {
        let projects = self.discover_in(&self.roots);
        if !self.custom_roots {
            Cache {
                updated: ui::now_secs(),
                projects: projects
                    .iter()
                    .map(|p| CachedProject {
                        name: p.name.clone(),
                        path: p.path.clone(),
                        kinds: p.kinds.iter().map(|k| k.to_string()).collect(),
                    })
                    .collect(),
            }
            .save();
        }
        projects
    }

    pub fn discover_in(&self, roots: &[PathBuf]) -> Vec<Project> {
        let c = Counter::new();
        let sp = Spinner::start(
            "Finding projects",
            Some(c.clone()),
            SpinMode::Found("projects"),
        );
        let opts = DiscoverOpts {
            max_depth: self.cfg.max_depth,
            skip: &self.cfg.skip,
        };
        let out = walk::discover(roots, &opts, Some(&c));
        sp.finish();
        out
    }

    pub fn analyze(&self, projects: &[Project]) -> Vec<Analysis> {
        let c = Counter::new();
        let sp = Spinner::start("Measuring projects", Some(c.clone()), SpinMode::Files);
        let out = walk::analyze_all(projects, Some(&c));
        sp.finish();
        out
    }

    /// Resolve a user-supplied target: an existing path, or a project name.
    pub fn resolve(&self, target: &str) -> Result<PathBuf> {
        let p = PathBuf::from(target);
        if p.exists() {
            return Ok(normalize(&p));
        }
        if let Some(path) = self.lookup_name(target) {
            return Ok(path);
        }
        bail!("'{target}' is neither a folder nor a known project name (see `rscan projects`)")
    }

    /// Like [`resolve`](Self::resolve) but names must match exactly (case-insensitive)
    /// and unambiguously — used by destructive commands, where a typo must
    /// never silently select some other project.
    pub fn resolve_exact(&self, target: &str) -> Result<PathBuf> {
        let p = PathBuf::from(target);
        if p.exists() {
            return Ok(normalize(&p));
        }
        let hits: Vec<PathBuf> = self
            .discover()
            .into_iter()
            .filter(|p| p.name.eq_ignore_ascii_case(target))
            .map(|p| p.path)
            .collect();
        match hits.len() {
            1 => Ok(hits.into_iter().next().unwrap()),
            0 => bail!(
                "'{target}' is neither a folder nor a project name (names must match exactly here; see `rscan projects`)"
            ),
            _ => bail!(
                "'{target}' matches {} projects — pass the path instead:\n{}",
                hits.len(),
                hits.iter()
                    .map(|h| format!("    {}", h.display()))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }
    }

    /// Fuzzy project lookup: cached list first, fresh discovery as fallback.
    pub fn lookup_name(&self, query: &str) -> Option<PathBuf> {
        if let Some(cache) = Cache::load()
            && let Some(hit) = best_match(cache.projects.iter().map(|p| (&p.name, &p.path)), query)
            && hit.exists()
        {
            return Some(hit);
        }
        let fresh = self.discover();
        best_match(fresh.iter().map(|p| (&p.name, &p.path)), query)
    }
}

/// exact > prefix > substring > subsequence; shorter names win; remaining
/// ties go to the most recently active project (others are listed on stderr).
pub fn best_match<'a>(
    items: impl Iterator<Item = (&'a String, &'a PathBuf)>,
    query: &str,
) -> Option<PathBuf> {
    let q = query.to_lowercase();
    let mut ranked: Vec<((u8, usize), PathBuf)> = Vec::new();
    for (name, path) in items {
        let n = name.to_lowercase();
        let score = if n == q {
            0
        } else if n.starts_with(&q) {
            1
        } else if n.contains(&q) {
            2
        } else if is_subsequence(&q, &n) {
            3
        } else {
            continue;
        };
        ranked.push(((score, n.chars().count()), path.clone()));
    }
    let best = ranked.iter().map(|r| r.0).min()?;
    let mut tied: Vec<PathBuf> = ranked
        .into_iter()
        .filter(|r| r.0 == best)
        .map(|r| r.1)
        .collect();
    if tied.len() > 1 {
        tied.sort_by_key(|p| std::cmp::Reverse(activity(p)));
        if !ui::quiet() {
            for other in &tied[1..] {
                eprintln!("  also matches: {}", other.display());
            }
        }
    }
    tied.into_iter().next()
}

/// Rough "last used" time: git index (touched by most git commands) or the folder itself.
fn activity(p: &std::path::Path) -> std::time::SystemTime {
    let m = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    m(&p.join(".git").join("index"))
        .or_else(|| m(p))
        .unwrap_or(std::time::UNIX_EPOCH)
}

fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fuzzy() {
        let items = [
            ("rscan".to_string(), PathBuf::from("/a")),
            ("rscan-web".to_string(), PathBuf::from("/b")),
            ("my-api".to_string(), PathBuf::from("/c")),
        ];
        let m = |q| best_match(items.iter().map(|(n, p)| (n, p)), q);
        assert_eq!(m("RSCAN"), Some(PathBuf::from("/a")));
        assert_eq!(m("rsc"), Some(PathBuf::from("/a")));
        assert_eq!(m("web"), Some(PathBuf::from("/b")));
        assert_eq!(m("mapi"), Some(PathBuf::from("/c")));
        assert_eq!(m("zzz"), None);
    }
}
