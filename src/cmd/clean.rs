//! Safely delete regeneratable folders.
//!
//! Safety layers, in order:
//!  1. Only folders matched by a rule *and* its marker (Cargo.toml next to
//!     `target/`, pyvenv.cfg inside a venv, a .csproj next to `bin/`…).
//!  2. Folders containing git-tracked files are skipped (someone committed them).
//!  3. Everything is listed with path, size and how to regenerate it, and you
//!     choose what goes (everything / build only / deps only / pick).
//!  4. A final yes/no confirmation (default: no). Non-interactive use needs --yes.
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
use dialoguer::{Confirm, MultiSelect, Select, theme::ColorfulTheme};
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
}

#[derive(Clone, Serialize)]
struct Item {
    project: String,
    project_path: PathBuf,
    path: PathBuf,
    category: Category,
    eco: &'static str,
    regen: &'static str,
    bytes: u64,
    files: u64,
}

impl Item {
    fn from(p: &Project, a: &Artifact) -> Self {
        Item {
            project: p.label.clone(),
            project_path: p.path.clone(),
            path: a.path.clone(),
            category: a.rule.category,
            eco: a.rule.eco,
            regen: a.rule.regen,
            bytes: a.bytes,
            files: a.files,
        }
    }
    fn folder(&self) -> String {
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
        for art in &a.artifacts {
            let c = art.rule.category;
            let wanted = !any_cat
                || (o.deps && c == Category::Deps)
                || (o.build && c == Category::Build)
                || (o.cache && c == Category::Cache);
            if wanted && art.bytes >= o.min_size.unwrap_or(1) {
                items.push(Item::from(p, art));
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

    // ── choose ─────────────────────────────────────────────────────────
    let selected: Vec<Item> = if o.yes {
        items
    } else {
        if !Term::stderr().is_term() {
            bail!("refusing to delete without confirmation in a non-interactive shell; pass --yes");
        }
        match choose(&items, any_cat)? {
            Some(s) if !s.is_empty() => s,
            _ => {
                println!("  Cancelled — nothing deleted.");
                return Ok(());
            }
        }
    };

    if !o.yes {
        let verb = if o.trash {
            "Move to trash"
        } else {
            "Permanently delete"
        };
        let ok = Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(format!(
                "{verb} {} folder{} ({})?",
                selected.len(),
                if selected.len() == 1 { "" } else { "s" },
                ui::bytes(total(&selected))
            ))
            .default(false)
            .interact()?;
        if !ok {
            println!("  Cancelled — nothing deleted.");
            return Ok(());
        }
    }

    delete(&selected, o.trash, false)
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

fn choose(items: &[Item], filtered: bool) -> Result<Option<Vec<Item>>> {
    let theme = ColorfulTheme::default();
    let of = |f: &dyn Fn(&Item) -> bool| items.iter().filter(|i| f(i)).cloned().collect::<Vec<_>>();
    let mut options: Vec<(String, Option<Vec<Item>>)> = Vec::new();
    options.push((
        format!(
            "Everything listed — {} in {} folders",
            ui::bytes(total(items)),
            items.len()
        ),
        Some(items.to_vec()),
    ));
    if !filtered {
        let build = of(&|i| i.category != Category::Deps);
        let deps = of(&|i| i.category == Category::Deps);
        if !build.is_empty() && !deps.is_empty() {
            options.push((
                format!(
                    "Build output + caches only — {} (keep dependencies)",
                    ui::bytes(total(&build))
                ),
                Some(build),
            ));
            options.push((
                format!("Dependencies only — {}", ui::bytes(total(&deps))),
                Some(deps),
            ));
        }
    }
    options.push(("Let me pick folders…".into(), None));
    options.push(("Cancel".into(), Some(Vec::new())));

    let labels: Vec<&str> = options.iter().map(|(l, _)| l.as_str()).collect();
    let Some(pick) = Select::with_theme(&theme)
        .with_prompt("What should be cleaned?")
        .items(&labels)
        .default(0)
        .interact_opt()?
    else {
        return Ok(None);
    };
    if let Some(sel) = &options[pick].1 {
        return Ok(Some(sel.clone()));
    }

    let width = ui::term_width().saturating_sub(40).max(20);
    let labels: Vec<String> = items
        .iter()
        .map(|i| {
            format!(
                "{:>9}  {:<5}  {}",
                ui::bytes(i.bytes),
                i.category.label(),
                ui::truncate_left(&ui::short_path(&i.path), width)
            )
        })
        .collect();
    let defaults = vec![true; items.len()];
    let Some(chosen) = MultiSelect::with_theme(&theme)
        .with_prompt("Space toggles, Enter confirms")
        .items(&labels)
        .defaults(&defaults)
        .max_length(20)
        .interact_opt()?
    else {
        return Ok(None);
    };
    Ok(Some(chosen.into_iter().map(|i| items[i].clone()).collect()))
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
