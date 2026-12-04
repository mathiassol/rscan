//! Platform-optimised directory listing.
//!
//! Every command in rscan sits on top of [`read_dir`], which returns the
//! entries of one directory together with size + modification time.
//!
//! * **Windows** – `FindFirstFileExW` with `FindExInfoBasic` (skips 8.3 short
//!   name generation) and `FIND_FIRST_EX_LARGE_FETCH` (bigger kernel buffers).
//!   Size, attributes and mtime arrive with the listing itself, so a full scan
//!   needs *zero* per-file metadata calls. Long paths are handled via `\\?\`.
//! * **Linux / macOS** – `readdir` file types (`d_type`) avoid `stat` calls
//!   entirely when only the shape of the tree is needed (project discovery);
//!   when sizes are needed, directory-relative `fstatat`/`statx` is used.
//!
//! Symlinks, junctions and other name-surrogate reparse points are reported as
//! [`Kind::Link`] and are never followed by any walker in this crate.

use std::ffi::OsString;
use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(not(windows))]
mod unix;
#[cfg(not(windows))]
use unix as imp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    #[cfg_attr(windows, allow(dead_code))]
    Other,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    /// Logical size in bytes (files only, 0 otherwise or when `meta` = false on unix).
    pub size: u64,
    /// Last write time, seconds since UNIX epoch (0 = unknown).
    pub mtime: u64,
    /// Cloud placeholder (OneDrive etc.). Contents are not local; never read them.
    pub cloud: bool,
}

impl Entry {
    #[inline]
    pub fn name_str(&self) -> &str {
        self.name.to_str().unwrap_or("")
    }
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }
}

/// List a directory. `meta` = whether size/mtime are needed (free on Windows).
#[inline]
pub fn read_dir(path: &Path, meta: bool) -> std::io::Result<Vec<Entry>> {
    imp::read_dir(path, meta)
}

/// File-name equality as the platform's filesystem sees it: case-sensitive on
/// Linux (where `Build/` and `build/` are different folders), case-insensitive
/// on Windows and macOS.
#[inline]
pub fn name_eq(a: &str, b: &str) -> bool {
    if cfg!(target_os = "linux") {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

/// A directory listing with convenience lookups used by rule matching.
pub struct Listing<'a> {
    pub entries: &'a [Entry],
}

impl<'a> Listing<'a> {
    pub fn new(entries: &'a [Entry]) -> Self {
        Self { entries }
    }

    /// Does this listing contain `pattern`?
    /// Patterns: `name` (exact; see [`name_eq`]), `*.ext` (suffix), `name/` (must be a dir).
    pub fn has(&self, pattern: &str) -> bool {
        if let Some(dir) = pattern.strip_suffix('/') {
            return self
                .entries
                .iter()
                .any(|e| e.is_dir() && name_eq(e.name_str(), dir));
        }
        if let Some(ext) = pattern.strip_prefix('*') {
            return self.entries.iter().any(|e| {
                let n = e.name_str();
                n.len() > ext.len()
                    && n.is_char_boundary(n.len() - ext.len())
                    && name_eq(&n[n.len() - ext.len()..], ext)
            });
        }
        self.entries.iter().any(|e| name_eq(e.name_str(), pattern))
    }

    pub fn has_any(&self, patterns: &[&str]) -> bool {
        patterns.iter().any(|p| self.has(p))
    }

    pub fn has_all(&self, patterns: &[&str]) -> bool {
        patterns.iter().all(|p| self.has(p))
    }
}
