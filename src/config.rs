//! User configuration (`config.toml`) and the project cache.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Folders searched for projects. Empty = your home folder.
    pub roots: Vec<PathBuf>,
    /// How deep to look for projects below each root.
    pub max_depth: usize,
    /// Extra folder names to skip while searching for projects.
    pub skip: Vec<String>,
    /// Projects not touched for this many days count as stale.
    pub stale_days: u64,
    /// Check GitHub (at most daily, in the background) for new versions.
    pub update_check: bool,
    /// Projects `rscan clean` must never touch (`rscan protect <name>`).
    pub protected: Vec<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            max_depth: 6,
            skip: Vec::new(),
            stale_days: 90,
            update_check: true,
            protected: Vec::new(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RSCAN_CONFIG_DIR") {
        return PathBuf::from(p);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rscan")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RSCAN_CONFIG_DIR") {
        return PathBuf::from(p);
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rscan")
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(s) => {
                toml::from_str(&s).with_context(|| format!("invalid config: {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let body = toml::to_string_pretty(self)?;
        let text = format!(
            "# rscan configuration — https://github.com/mathiassol/rscan\n\
             # roots:      folders searched for projects (empty = home folder)\n\
             # max_depth:  how deep to search below each root\n\
             # skip:       extra folder names to ignore while searching\n\
             # stale_days: projects untouched this long count as stale\n\
             # update_check: look for new rscan versions once a day (true/false)\n\
             # protected:  projects `rscan clean` never touches (rscan protect / unprotect)\n\n{body}"
        );
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
    }

    /// Is `project` (or a folder inside it) protected from `rscan clean`?
    pub fn is_protected(&self, project: &Path) -> bool {
        let canon = |p: &Path| {
            let s = normalize(p).to_string_lossy().replace('\\', "/");
            let s = s.trim_end_matches('/').to_string();
            if cfg!(target_os = "linux") {
                s
            } else {
                s.to_lowercase()
            }
        };
        let me = canon(project);
        self.protected.iter().any(|p| {
            let p = canon(p);
            me == p || me.starts_with(&format!("{p}/"))
        })
    }

    /// Add (`on = true`) or remove protection for a project; returns whether it changed.
    pub fn set_protected(&mut self, project: &Path, on: bool) -> bool {
        let p = normalize(project);
        if on {
            if self.is_protected(&p) {
                return false;
            }
            self.protected.push(p);
            true
        } else {
            let before = self.protected.len();
            let probe = Config {
                protected: vec![p.clone()],
                ..Config::default()
            };
            self.protected.retain(|x| !probe.is_protected(x));
            self.protected.len() != before
        }
    }

    /// Effective search roots: CLI override > config > home.
    pub fn roots(&self, cli: &[PathBuf]) -> Vec<PathBuf> {
        let list: Vec<PathBuf> = if !cli.is_empty() {
            cli.to_vec()
        } else if !self.roots.is_empty() {
            self.roots.clone()
        } else {
            dirs::home_dir().into_iter().collect()
        };
        list.into_iter()
            .map(|p| normalize(&p))
            .filter(|p| p.is_dir())
            .collect()
    }
}

/// Absolute path without the `\\?\` prefix canonicalize adds on Windows.
pub fn normalize(p: &Path) -> PathBuf {
    let expanded = if let Ok(rest) = p.strip_prefix("~") {
        dirs::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| p.to_path_buf())
    } else {
        p.to_path_buf()
    };
    let abs = std::path::absolute(&expanded).unwrap_or(expanded);
    let s = abs.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && !rest.starts_with("UNC")
    {
        return PathBuf::from(rest);
    }
    abs
}

// ── project cache (for `rscan path`) ───────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedProject {
    pub name: String,
    pub path: PathBuf,
    pub kinds: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cache {
    pub updated: u64,
    pub projects: Vec<CachedProject>,
}

fn cache_path() -> PathBuf {
    data_dir().join("projects.json")
}

impl Cache {
    pub fn load() -> Option<Self> {
        let s = std::fs::read_to_string(cache_path()).ok()?;
        serde_json::from_str(&s).ok()
    }
    pub fn save(&self) {
        let p = cache_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string(self) {
            let _ = std::fs::write(p, s);
        }
    }
}
