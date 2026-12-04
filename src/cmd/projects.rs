use super::Ctx;
use crate::cli::SortBy;
use crate::ui::{self, Align, Table};
use anyhow::Result;
use console::style;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Serialize)]
struct Row {
    name: String,
    #[serde(skip)]
    label: String,
    path: PathBuf,
    kinds: Vec<&'static str>,
    git: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reclaimable: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_change: Option<u64>,
}

pub fn kinds_label(kinds: &[&str]) -> String {
    kinds.iter().take(2).copied().collect::<Vec<_>>().join("·")
}

pub fn run(ctx: &Ctx, filter: Option<String>, sort: SortBy, quick: bool) -> Result<()> {
    let t = Instant::now();
    let mut projects = ctx.discover();
    if let Some(f) = &filter {
        let f = f.to_lowercase();
        projects.retain(|p| p.name.to_lowercase().contains(&f));
    }
    let analyses = if quick {
        None
    } else {
        Some(ctx.analyze(&projects))
    };

    let mut rows: Vec<Row> = projects
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let a = analyses.as_ref().map(|a| &a[i]);
            Row {
                name: p.name.clone(),
                label: p.label.clone(),
                path: p.path.clone(),
                kinds: p.kinds.clone(),
                git: p.git,
                bytes: a.map(|a| a.bytes),
                reclaimable: a.map(|a| a.reclaimable()),
                last_change: a.map(|a| a.newest),
            }
        })
        .collect();

    match sort {
        SortBy::Name => {}
        SortBy::Size => rows.sort_by_key(|r| std::cmp::Reverse(r.bytes.unwrap_or(0))),
        SortBy::Recent => rows.sort_by_key(|r| std::cmp::Reverse(r.last_change.unwrap_or(0))),
        SortBy::Reclaimable => rows.sort_by_key(|r| std::cmp::Reverse(r.reclaimable.unwrap_or(0))),
    }

    if ctx.json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    ui::title("projects", &format!("in {}", ctx.roots_label()));
    if rows.is_empty() {
        println!("  No projects found.");
        ui::hint(&format!(
            "Point rscan at your code: {}",
            ui::cmd("rscan config add <folder>")
        ));
        return Ok(());
    }

    let mut table = if quick {
        Table::new(&[
            ("PROJECT", Align::Left),
            ("TYPE", Align::Left),
            ("PATH", Align::Left),
        ])
        .flex(2)
    } else {
        Table::new(&[
            ("PROJECT", Align::Left),
            ("TYPE", Align::Left),
            ("SIZE", Align::Right),
            ("REBUILDABLE", Align::Right),
            ("LAST CHANGE", Align::Left),
            ("PATH", Align::Left),
        ])
        .flex(5)
    };
    for r in &rows {
        let mut name = if r.git {
            style(&r.label).bold().to_string()
        } else {
            format!("{} {}", style(&r.label).bold(), style("(no git)").dim())
        };
        if ctx.cfg.is_protected(&r.path) {
            name = format!("{name} {}", style("🔒").yellow());
        }
        let kinds = style(kinds_label(&r.kinds)).cyan().to_string();
        let path = style(ui::short_path(&r.path)).dim().to_string();
        if quick {
            table.row(vec![name, kinds, path]);
        } else {
            table.row(vec![
                name,
                kinds,
                ui::bytes_c(r.bytes.unwrap_or(0)),
                ui::bytes_c(r.reclaimable.unwrap_or(0)),
                ui::ago_c(r.last_change.unwrap_or(0)),
                path,
            ]);
        }
    }
    table.print();
    println!();

    let total: u64 = rows.iter().filter_map(|r| r.bytes).sum();
    let recl: u64 = rows.iter().filter_map(|r| r.reclaimable).sum();
    let mut summary = format!("  {} projects", style(rows.len()).bold());
    if !quick {
        summary += &format!(
            " · {} on disk · {} rebuildable",
            style(ui::bytes(total)).bold(),
            style(ui::bytes(recl)).yellow().bold()
        );
    }
    summary += &style(format!(" · {}", ui::duration(t.elapsed())))
        .dim()
        .to_string();
    println!("{summary}");
    if recl > 256 << 20 {
        ui::hint(&format!(
            "{} of that is dependencies, build output and caches your tools can rebuild. {} lets you pick — nothing is preselected or deleted without a Y.",
            ui::bytes(recl),
            ui::cmd("rscan clean")
        ));
    }
    println!();
    Ok(())
}
