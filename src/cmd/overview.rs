//! `rscan` with no arguments: a one-screen dashboard.

use super::{Ctx, status};
use crate::ui::{self, SpinMode, Spinner};
use anyhow::Result;
use console::style;
use serde::Serialize;
use std::collections::HashMap;
use std::time::Instant;

pub fn run(ctx: &Ctx) -> Result<()> {
    let t = Instant::now();
    let projects = ctx.discover();
    let analyses = ctx.analyze(&projects);
    let sp = Spinner::start("Checking git", None, SpinMode::Plain);
    let git = status::collect(&projects);
    sp.finish();

    let total: u64 = analyses.iter().map(|a| a.bytes).sum();
    // Protected projects are never cleaned, so they don't count as rebuildable.
    let open: Vec<usize> = (0..projects.len())
        .filter(|&i| !ctx.cfg.is_protected(&projects[i].path))
        .collect();
    let recl: u64 = open.iter().map(|&i| analyses[i].reclaimable()).sum();
    let folders: usize = open.iter().map(|&i| analyses[i].artifacts.len()).sum();
    let cutoff = ui::now_secs().saturating_sub(ctx.cfg.stale_days * 86400);
    let stale: Vec<usize> = (0..projects.len())
        .filter(|&i| analyses[i].newest > 0 && analyses[i].newest < cutoff)
        .collect();
    let stale_bytes: u64 = stale.iter().map(|&i| analyses[i].bytes).sum();
    let risky: Vec<usize> = git
        .iter()
        .filter(|(_, s)| s.at_risk())
        .map(|(i, _)| *i)
        .collect();

    let mut kinds: HashMap<&str, usize> = HashMap::new();
    for p in &projects {
        if let Some(k) = p.kinds.first() {
            *kinds.entry(k).or_default() += 1;
        }
    }
    let mut kinds: Vec<(&str, usize)> = kinds.into_iter().collect();
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1));

    if ctx.json {
        #[derive(Serialize)]
        struct Out {
            projects: usize,
            bytes: u64,
            reclaimable: u64,
            regeneratable_folders: usize,
            stale: usize,
            stale_bytes: u64,
            at_risk: usize,
        }
        let out = Out {
            projects: projects.len(),
            bytes: total,
            reclaimable: recl,
            regeneratable_folders: folders,
            stale: stale.len(),
            stale_bytes,
            at_risk: risky.len(),
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    ui::title(
        "",
        &format!("{} · {}", ctx.roots_label(), ui::duration(t.elapsed())),
    );
    let label = |s: &str| style(format!("{s:<13}")).dim().to_string();

    let kinds_s: Vec<String> = kinds
        .iter()
        .take(5)
        .map(|(k, n)| format!("{k} {n}"))
        .collect();
    println!(
        "  {}{}  {}",
        label("Projects"),
        style(projects.len()).bold(),
        style(kinds_s.join(" · ")).dim()
    );
    println!("  {}{}", label("On disk"), style(ui::bytes(total)).bold());
    println!(
        "  {}{}  {}",
        label("Rebuildable"),
        style(ui::bytes(recl)).yellow().bold(),
        style(format!(
            "deps, build output, caches in {folders} folders  →  review: rscan clean"
        ))
        .dim()
    );
    println!(
        "  {}{}  {}",
        label("Stale"),
        style(format!("{} projects", stale.len())).bold(),
        style(format!(
            "{} untouched for {}+ days  →  rscan stale",
            ui::bytes(stale_bytes),
            ctx.cfg.stale_days
        ))
        .dim()
    );
    let risk_names: Vec<&str> = risky
        .iter()
        .take(4)
        .map(|&i| projects[i].label.as_str())
        .collect();
    println!(
        "  {}{}  {}",
        label("At risk"),
        if risky.is_empty() {
            style("0 repos".to_string()).green().bold()
        } else {
            style(format!("{} repos", risky.len())).red().bold()
        },
        style(if risky.is_empty() {
            "everything committed & pushed".to_string()
        } else {
            format!(
                "{}{}  →  rscan status",
                risk_names.join(", "),
                if risky.len() > 4 { ", …" } else { "" }
            )
        })
        .dim()
    );

    let mut by_size: Vec<usize> = (0..projects.len()).collect();
    by_size.sort_by_key(|&i| std::cmp::Reverse(analyses[i].bytes));
    let biggest: Vec<String> = by_size
        .iter()
        .take(3)
        .map(|&i| {
            format!(
                "{} {}",
                projects[i].label,
                style(ui::bytes(analyses[i].bytes)).dim()
            )
        })
        .collect();
    if !biggest.is_empty() {
        println!("  {}{}", label("Biggest"), biggest.join(", "));
    }
    let mut recent: Vec<usize> = (0..projects.len()).collect();
    recent.sort_by_key(|&i| std::cmp::Reverse(analyses[i].newest));
    let recent: Vec<String> = recent
        .iter()
        .take(3)
        .filter(|&&i| analyses[i].newest > 0)
        .map(|&i| {
            format!(
                "{} {}",
                projects[i].label,
                style(ui::ago(analyses[i].newest)).dim()
            )
        })
        .collect();
    if !recent.is_empty() {
        println!("  {}{}", label("Recent"), recent.join(", "));
    }
    println!();
    println!(
        "  {}",
        style("Commands: projects · size · clean · scan · stale · status · dupes · path · config   (rscan --help)")
            .dim()
    );
    println!();
    Ok(())
}
