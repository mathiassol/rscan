//! Safely delete regeneratable folders.
//!
//! Safety layers, in order:
//!  1. Only folders matched by a rule *and* its marker (Cargo.toml next to
//!     `target/`, pyvenv.cfg inside a venv, a .csproj next to `bin/`…).
//!  2. Folders containing git-tracked files are skipped (someone committed them).
//!  3. Protected projects (`rscan protect`) are never touched.
//!  4. In a terminal you pick projects/folders on an interactive screen where
//!     nothing is preselected, then confirm Y/N (default: No). Text mode lists
//!     everything and asks once; scripts need --yes.
//!  5. Right before deletion each path is re-checked: still a real directory
//!     (not a symlink/junction), not a filesystem root or your home folder.
//!  6. Every deletion is appended to an audit log (clean-log.jsonl).

use super::Ctx;
use crate::config::{data_dir, normalize};
use crate::git;
use crate::rules::Category;
use crate::ui::{self, Align, Table};
use crate::walk::{Analysis, Artifact, Project};
use anyhow::{Result, bail};
use console::{Term, style};
use dialoguer::{Confirm, theme::ColorfulTheme};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

pub struct Opts {
    pub targets: Vec<String>,
    pub deps: bool,
    pub build: bool,
    pub cache: bool,
    pub older_than: Option<u64>,
    pub min_size: Option<u64>,
    pub dry_run: bool,
    pub yes: bool,
    pub trash: bool,
    pub plain: bool,
}

/// One rebuildable folder that `clean` may remove.
#[derive(Clone, Serialize)]
pub struct Item {
    pub project: String,
    pub project_path: PathBuf,
    pub path: PathBuf,
    pub category: Category,
    pub eco: &'static str,
    pub regen: &'static str,
    pub bytes: u64,
    pub files: u64,
    #[serde(skip)]
    pub kinds: String,
    #[serde(skip)]
    pub project_newest: u64,
    pub protected: bool,
}

impl Item {
    fn from(p: &Project, a: &Analysis, art: &Artifact, protected: bool) -> Self {
        Item {
            project: p.label.clone(),
            project_path: p.path.clone(),
            path: art.path.clone(),
            category: art.rule.category,
            eco: art.rule.eco,
            regen: art.rule.regen,
            bytes: art.bytes,
            files: art.files,
            kinds: super::projects::kinds_label(&p.kinds),
            project_newest: a.newest,
            protected,
        }
    }
    pub fn folder(&self) -> String {
        self.path
            .strip_prefix(&self.project_path)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| self.path.display().to_string())
    }
}

fn gather(ctx: &Ctx, targets: &[String]) -> Result<(Vec<Project>, Vec<Analysis>, Vec<PathBuf>)> {
    let mut roots = Vec::new();
    for t in targets {
        roots.push(ctx.resolve_exact(t)?);
    }
    let projects = if targets.is_empty() {
        ctx.discover()
    } else {
        let mut found = ctx.discover_in(&roots);
        // A target that isn't (and doesn't contain) a project is still cleanable:
        // artifact rules are self-verifying, so analyse it as a pseudo-project.
        for r in &roots {
            if !found
                .iter()
                .any(|p| p.path.starts_with(r) || r.starts_with(&p.path))
            {
                found.push(Project {
                    name: r
                        .file_name()
                        .map_or_else(|| r.display().to_string(), |n| n.to_string_lossy().into()),
                    label: r
                        .file_name()
                        .map_or_else(|| r.display().to_string(), |n| n.to_string_lossy().into()),
                    path: r.clone(),
                    kinds: vec![],
                    git: r.join(".git").exists(),
                });
            }
        }
        found
    };
    let analyses = ctx.analyze(&projects);
    Ok((projects, analyses, roots))
}

/// The closest folder at or above `path`'s parent (up to the project root)
/// that has its own `.git` — a submodule, nested repo, or the project itself.
fn nearest_repo(path: &Path, project_root: &Path) -> PathBuf {
    for dir in path.ancestors().skip(1) {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        if dir == project_root || !dir.starts_with(project_root) {
            break;
        }
    }
    project_root.to_path_buf()
}

/// `path` relative to `base`, with `/` separators (git pathspec form).
fn rel_slash(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn total(items: &[Item]) -> u64 {
    items.iter().map(|i| i.bytes).sum()
}

fn cat_style(c: Category) -> String {
    match c {
        Category::Deps => style("deps").magenta().to_string(),
        Category::Build => style("build").blue().to_string(),
        Category::Cache => style("cache").green().to_string(),
    }
}

pub fn run(ctx: &Ctx, o: Opts) -> Result<()> {
    let (projects, analyses, roots) = gather(ctx, &o.targets)?;
    let now = ui::now_secs();
    let any_cat = o.deps || o.build || o.cache;
    // The interactive screen is the default whenever a person is at the keyboard.
    let interactive = !o.yes
        && !o.dry_run
        && !o.plain
        && !ctx.json
        && Term::stdout().is_term()
        && Term::stderr().is_term();
    let wanted = |c: Category| {
        !any_cat
            || (o.deps && c == Category::Deps)
            || (o.build && c == Category::Build)
            || (o.cache && c == Category::Cache)
    };

    // ── collect candidates ─────────────────────────────────────────────
    let mut items: Vec<Item> = Vec::new();
    let mut too_recent = 0usize;
    for (p, a) in projects.iter().zip(&analyses) {
        if let Some(age) = o.older_than
            && a.newest > now.saturating_sub(age)
        {
            if !a.artifacts.is_empty() {
                too_recent += 1;
            }
            continue;
        }
        let protected = ctx.cfg.is_protected(&p.path);
        for art in &a.artifacts {
            // The screen shows every category (filters are toggles there);
            // text mode applies the --deps/--build/--cache flags up front.
            if (interactive || wanted(art.rule.category)) && art.bytes >= o.min_size.unwrap_or(1) {
                items.push(Item::from(p, a, art, protected));
            }
        }
    }

    // ── safety: never touch folders with git-tracked content ───────────
    // Asked of the *nearest* repository (submodules and nested repos have
    // their own index). If git can't answer, the folder is skipped.
    let mut by_repo: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        by_repo
            .entry(nearest_repo(&it.path, &it.project_path))
            .or_default()
            .push(i);
    }
    let mut flagged: Vec<(usize, String)> = by_repo
        .par_iter()
        .flat_map(|(repo, idx)| {
            let rel: Vec<String> = idx
                .iter()
                .map(|&i| rel_slash(&items[i].path, repo))
                .collect();
            match git::tracked_among(repo, &rel) {
                Ok(hits) => idx
                    .iter()
                    .zip(&rel)
                    .filter(|(_, r)| hits.contains(*r))
                    .map(|(&i, _)| (i, "contains files tracked by git".to_string()))
                    .collect::<Vec<_>>(),
                Err(e) => idx
                    .iter()
                    .map(|&i| (i, format!("git could not confirm it's untracked ({e})")))
                    .collect(),
            }
        })
        .collect();
    flagged.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
    let mut tracked: Vec<(Item, String)> = Vec::new();
    for (i, why) in flagged {
        tracked.push((items.remove(i), why));
    }

    items.sort_by_key(|a| std::cmp::Reverse(a.bytes));

    // ── interactive screen ─────────────────────────────────────────────
    if interactive {
        if items.is_empty() {
            println!(
                "\n  {} Nothing rebuildable found — {} projects checked.\n",
                style("✓").green().bold(),
                projects.len()
            );
            return Ok(());
        }
        let mut notes = Vec::new();
        if !tracked.is_empty() {
            notes.push(format!(
                "{} folder(s) hidden because git tracks files in them (safe by design).",
                tracked.len()
            ));
        }
        if too_recent > 0 {
            notes.push(format!(
                "{too_recent} recently active project(s) left out (--older-than)."
            ));
        }
        if notes.is_empty() {
            notes.push(
                "Nothing is selected. Space selects a project, Tab lets you pick single folders, p protects a project forever."
                    .into(),
            );
        }
        let show = [
            wanted(Category::Deps),
            wanted(Category::Build),
            wanted(Category::Cache),
        ];
        return match super::clean_tui::run(items, show, o.trash, notes)? {
            super::clean_tui::Outcome::Clean { items, trash } => {
                println!();
                delete(&items, trash, false)
            }
            super::clean_tui::Outcome::Cancel => {
                println!("  Cancelled — nothing was deleted.");
                Ok(())
            }
        };
    }

    // Text / script modes never touch protected projects.
    let protected: Vec<String> = {
        let mut v: Vec<String> = items
            .iter()
            .filter(|i| i.protected)
            .map(|i| i.project.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    };
    items.retain(|i| !i.protected);

    if ctx.json {
        if o.dry_run || !o.yes {
            println!("{}", serde_json::to_string_pretty(&items)?);
            return Ok(());
        }
        return delete(&items, o.trash, true);
    }

    ui::title(
        "clean",
        &if o.targets.is_empty() {
            format!("projects in {}", ctx.roots_label())
        } else {
            roots
                .iter()
                .map(|r| ui::short_path(r))
                .collect::<Vec<_>>()
                .join(", ")
        },
    );

    if !tracked.is_empty() {
        for (t, why) in &tracked {
            ui::warn(&format!(
                "skipping {} — {why}",
                style(ui::short_path(&t.path)).dim()
            ));
        }
        println!();
    }
    if !protected.is_empty() {
        println!(
            "  {} {} protected — skipped: {}",
            style("🔒").yellow(),
            protected.len(),
            style(protected.join(", ")).dim()
        );
        println!();
    }
    if items.is_empty() {
        println!(
            "  {} Nothing to clean — {} projects checked.",
            style("✓").green().bold(),
            projects.len()
        );
        if too_recent > 0 {
            println!(
                "  {}",
                style(format!(
                    "({too_recent} recently active projects were left alone)"
                ))
                .dim()
            );
        }
        println!();
        return Ok(());
    }

    print_items(&items);
    print_summary(&items);
    if too_recent > 0 {
        println!(
            "  {}",
            style(format!(
                "{too_recent} recently active projects left alone (--older-than)"
            ))
            .dim()
        );
    }
    println!();

    if o.dry_run {
        println!(
            "  {} Dry run — nothing was deleted.",
            style("i").cyan().bold()
        );
        println!();
        return Ok(());
    }

    // ── plain-text confirmation (--plain) or scripted (--yes) ──────────
    if !o.yes {
        if !Term::stderr().is_term() || !Term::stdout().is_term() {
            bail!("refusing to delete without confirmation in a non-interactive shell; pass --yes");
        }
        let projects_n = {
            let mut v: Vec<&PathBuf> = items.iter().map(|i| &i.project_path).collect();
            v.sort();
            v.dedup();
            v.len()
        };
        let verb = if o.trash {
            "Move to trash"
        } else {
            "Permanently delete"
        };
        let ok = Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(format!(
                "{verb} these {} folder{} in {projects_n} project{} ({})? Source code is not touched",
                items.len(),
                if items.len() == 1 { "" } else { "s" },
                if projects_n == 1 { "" } else { "s" },
                ui::bytes(total(&items))
            ))
            .default(false)
            .interact()?;
        if !ok {
            println!("  Cancelled — nothing was deleted.");
            return Ok(());
        }
    }

    delete(&items, o.trash, false)
}

fn print_items(items: &[Item]) {
    let mut t = Table::new(&[
        ("SIZE", Align::Right),
        ("TYPE", Align::Left),
        ("FOR", Align::Left),
        ("PROJECT", Align::Left),
        ("FOLDER", Align::Left),
        ("REGENERATE WITH", Align::Left),
    ])
    .flex(4);
    for it in items {
        t.row(vec![
            ui::bytes_c(it.bytes),
            cat_style(it.category),
            it.eco.to_string(),
            style(&it.project).bold().to_string(),
            it.folder(),
            style(it.regen).dim().to_string(),
        ]);
    }
    t.print();
    println!();
}

fn print_summary(items: &[Item]) {
    let mut parts = Vec::new();
    for c in [Category::Deps, Category::Build, Category::Cache] {
        let sel: Vec<&Item> = items.iter().filter(|i| i.category == c).collect();
        if !sel.is_empty() {
            parts.push(format!(
                "{} {} ({})",
                cat_style(c),
                ui::bytes(sel.iter().map(|i| i.bytes).sum()),
                sel.len()
            ));
        }
    }
    println!(
        "  {} {} in {} folders  {}",
        style("Total").bold(),
        style(ui::bytes(total(items))).yellow().bold(),
        items.len(),
        style(format!(
            "· {} files",
            ui::num(items.iter().map(|i| i.files).sum())
        ))
        .dim()
    );
    println!(
        "  {}",
        parts.join(style("  ·  ").dim().to_string().as_str())
    );
}

/// Last line of defence before an irreversible operation.
fn safe_to_delete(path: &Path) -> Result<(), String> {
    let md = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if md.file_type().is_symlink() {
        return Err("is a symlink/junction".into());
    }
    if !md.is_dir() {
        return Err("is no longer a directory".into());
    }
    let norm = normalize(path);
    // Count real segments only (a drive prefix like `C:` or the root don't count),
    // so `C:\node_modules` and `/node_modules` are both refused.
    let segments = norm
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count();
    if segments < 2 {
        return Err("path is too close to the filesystem root".into());
    }
    if let Some(h) = dirs::home_dir()
        && (norm == h || h.starts_with(&norm))
    {
        return Err("refusing to delete your home folder or a parent of it".into());
    }
    Ok(())
}

#[derive(Serialize)]
struct LogLine<'a> {
    time: u64,
    action: &'a str,
    path: &'a Path,
    bytes: u64,
    category: Category,
    eco: &'a str,
}

fn delete(items: &[Item], to_trash: bool, json: bool) -> Result<()> {
    let started = Instant::now();
    let pb = ui::progress_bar(total(items), if to_trash { "Trashing" } else { "Deleting" });
    let failures: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
    let freed = std::sync::atomic::AtomicU64::new(0);
    let log_path = data_dir().join("clean-log.jsonl");
    let _ = std::fs::create_dir_all(data_dir());
    let log = Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok(),
    );

    // Trash APIs are not thread-friendly on every OS; deletion is.
    let work = |it: &Item| {
        pb.set_message(ui::short_path(&it.path));
        let res = safe_to_delete(&it.path).and_then(|_| {
            if to_trash {
                trash::delete(&it.path).map_err(|e| e.to_string())
            } else {
                remove_dir_all::remove_dir_all(&it.path).map_err(|e| e.to_string())
            }
        });
        match res {
            Ok(()) => {
                freed.fetch_add(it.bytes, std::sync::atomic::Ordering::Relaxed);
                if let Some(f) = log.lock().unwrap().as_mut() {
                    let line = LogLine {
                        time: ui::now_secs(),
                        action: if to_trash { "trash" } else { "delete" },
                        path: &it.path,
                        bytes: it.bytes,
                        category: it.category,
                        eco: it.eco,
                    };
                    let _ = writeln!(f, "{}", serde_json::to_string(&line).unwrap_or_default());
                }
            }
            Err(e) => failures.lock().unwrap().push((it.path.clone(), e)),
        }
        pb.inc(it.bytes);
    };
    if to_trash {
        items.iter().for_each(work);
    } else {
        items.par_iter().for_each(work);
    }
    pb.finish_and_clear();

    let failures = failures.into_inner().unwrap();
    let freed = freed.into_inner();
    let ok = items.len() - failures.len();
    if json {
        #[derive(Serialize)]
        struct Failure<'a> {
            path: &'a Path,
            error: &'a str,
        }
        #[derive(Serialize)]
        struct Out<'a> {
            freed_bytes: u64,
            removed: Vec<&'a Path>,
            failed: Vec<Failure<'a>>,
        }
        let failed_paths: std::collections::HashSet<&Path> =
            failures.iter().map(|(p, _)| p.as_path()).collect();
        let out = Out {
            freed_bytes: freed,
            removed: items
                .iter()
                .map(|i| i.path.as_path())
                .filter(|p| !failed_paths.contains(p))
                .collect(),
            failed: failures
                .iter()
                .map(|(p, e)| Failure { path: p, error: e })
                .collect(),
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    println!(
        "  {} {} {} from {} folder{} in {}",
        style("✓").green().bold(),
        if to_trash { "Moved to trash:" } else { "Freed" },
        style(ui::bytes(freed)).green().bold(),
        ok,
        if ok == 1 { "" } else { "s" },
        ui::duration(started.elapsed())
    );
    if !failures.is_empty() {
        println!();
        for (p, e) in &failures {
            ui::warn(&format!("{} — {}", ui::short_path(p), e));
        }
        println!(
            "  {}",
            style(
                "Some folders could not be removed (files in use? close editors/servers and retry)."
            )
            .dim()
        );
    }
    println!(
        "  {}",
        style(format!("Log: {}", ui::short_path(&log_path))).dim()
    );
    println!();
    Ok(())
}
