use super::Ctx;
use crate::cli::ConfigAction;
use crate::config::{Config, config_path, normalize};
use crate::ui;
use anyhow::{Result, bail};
use console::style;

pub fn path(ctx: &Ctx, query: &str) -> Result<()> {
    match ctx.lookup_name(query) {
        Some(p) => {
            println!("{}", p.display());
            Ok(())
        }
        None => bail!("no project matching '{query}'"),
    }
}

pub fn config(ctx: &Ctx, action: Option<ConfigAction>) -> Result<()> {
    let mut cfg = ctx.cfg.clone();
    match action.unwrap_or(ConfigAction::Show) {
        ConfigAction::Show => {
            if ctx.json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
                return Ok(());
            }
            ui::title("config", &ui::short_path(&config_path()));
            let roots = if cfg.roots.is_empty() {
                format!(
                    "{} {}",
                    ui::short_path(&dirs::home_dir().unwrap_or_default()),
                    style("(default: home folder)").dim()
                )
            } else {
                cfg.roots
                    .iter()
                    .map(|r| ui::short_path(r))
                    .collect::<Vec<_>>()
                    .join("\n               ")
            };
            println!("  {}      {roots}", style("roots").bold());
            println!("  {}  {}", style("max_depth").bold(), cfg.max_depth);
            println!("  {}  {} days", style("stale_days").bold(), cfg.stale_days);
            println!(
                "  {} {}",
                style("update_check").bold(),
                if cfg.update_check {
                    "on (daily, in the background)"
                } else {
                    "off"
                }
            );
            println!(
                "  {}       {}",
                style("skip").bold(),
                if cfg.skip.is_empty() {
                    style("—").dim().to_string()
                } else {
                    cfg.skip.join(", ")
                }
            );
            println!();
            ui::hint(&format!(
                "Add a projects folder: {}",
                ui::cmd("rscan config add ~/projects")
            ));
            println!();
        }
        ConfigAction::Add { path } => {
            let p = normalize(&path);
            if !p.is_dir() {
                bail!("{} is not a folder", p.display());
            }
            if !cfg.roots.contains(&p) {
                cfg.roots.push(p.clone());
            }
            cfg.save()?;
            println!(
                "  {} Added {}",
                style("✓").green().bold(),
                ui::short_path(&p)
            );
        }
        ConfigAction::Remove { path } => {
            let p = normalize(&path);
            let before = cfg.roots.len();
            cfg.roots.retain(|r| r != &p && r != &path);
            if cfg.roots.len() == before {
                bail!("{} is not a configured root", path.display());
            }
            cfg.save()?;
            println!(
                "  {} Removed {}",
                style("✓").green().bold(),
                ui::short_path(&p)
            );
        }
        ConfigAction::Path => println!("{}", config_path().display()),
        ConfigAction::Reset => {
            Config::default().save()?;
            println!("  {} Config reset to defaults", style("✓").green().bold());
        }
    }
    Ok(())
}

/// `rscan protect` / `rscan unprotect` — protected projects are never cleaned.
pub fn protect(ctx: &Ctx, targets: &[String], on: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    if targets.is_empty() {
        ui::title("protect", "projects rscan clean will never touch");
        if cfg.protected.is_empty() {
            println!("  No protected projects yet.");
            ui::hint(&format!(
                "Protect one: {}  (or press p on the clean screen)",
                ui::cmd("rscan protect <name or path>")
            ));
        } else {
            for p in &cfg.protected {
                let gone = if p.exists() {
                    String::new()
                } else {
                    style("  (folder no longer exists)").dim().to_string()
                };
                println!("  {} {}{gone}", style("🔒").yellow(), ui::short_path(p));
            }
        }
        println!();
        return Ok(());
    }
    for t in targets {
        // Exact names only: a typo must never protect/unprotect some other project.
        let path = ctx.resolve_exact(t)?;
        let changed = cfg.set_protected(&path, on);
        let what = ui::short_path(&path);
        match (on, changed) {
            (true, true) => println!(
                "  {} Protected {what} — rscan clean will never touch it",
                style("🔒").yellow()
            ),
            (true, false) => println!("  {} {what} was already protected", style("i").cyan()),
            (false, true) => println!("  {} {what} is no longer protected", style("✓").green()),
            (false, false) => println!("  {} {what} wasn't protected", style("i").cyan()),
        }
    }
    cfg.save()
}

/// `rscan history` — what clean removed, newest first, from the audit log.
pub fn history(ctx: &Ctx, limit: usize) -> Result<()> {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Entry {
        time: u64,
        action: String,
        path: std::path::PathBuf,
        bytes: u64,
        #[serde(default)]
        eco: String,
    }
    let log = crate::config::data_dir().join("clean-log.jsonl");
    let mut entries: Vec<Entry> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.time));
    if ctx.json {
        entries.truncate(limit);
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }
    ui::title("history", "what rscan clean removed");
    if entries.is_empty() {
        println!("  Nothing yet — rscan hasn't deleted anything on this machine.");
        println!();
        return Ok(());
    }
    let total: u64 = entries.iter().map(|e| e.bytes).sum();
    let mut t = ui::Table::new(&[
        ("WHEN", ui::Align::Left),
        ("SIZE", ui::Align::Right),
        ("HOW", ui::Align::Left),
        ("FOR", ui::Align::Left),
        ("FOLDER", ui::Align::Left),
    ])
    .flex(4);
    for e in entries.iter().take(limit) {
        t.row(vec![
            format!("{} {}", ui::date(e.time), style(ui::ago(e.time)).dim()),
            ui::bytes(e.bytes),
            if e.action == "trash" {
                style("trash").green().to_string()
            } else {
                "deleted".into()
            },
            e.eco.clone(),
            ui::short_path(&e.path),
        ]);
    }
    t.print();
    println!();
    println!(
        "  {} removals in total · {} freed  {}",
        entries.len(),
        style(ui::bytes(total)).bold(),
        style(format!("· log: {}", ui::short_path(&log))).dim()
    );
    println!();
    Ok(())
}
