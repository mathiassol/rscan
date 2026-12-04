use super::{Ctx, projects::kinds_label, status};
use crate::ui::{self, Align, Table};
use anyhow::Result;
use console::style;
use serde::Serialize;
use std::path::PathBuf;

pub fn run(ctx: &Ctx, older_than: Option<u64>) -> Result<()> {
    let age = older_than.unwrap_or(ctx.cfg.stale_days * 86400);
    let cutoff = ui::now_secs().saturating_sub(age);
    let projects = ctx.discover();
    let analyses = ctx.analyze(&projects);

    let mut idx: Vec<usize> = (0..projects.len())
        .filter(|&i| analyses[i].newest > 0 && analyses[i].newest < cutoff)
        .collect();
    idx.sort_by_key(|&i| std::cmp::Reverse(analyses[i].bytes));
    let stale: Vec<_> = idx.iter().map(|&i| projects[i].clone()).collect();
    let git = status::collect(&stale);

    if ctx.json {
        #[derive(Serialize)]
        struct Row<'a> {
            name: &'a str,
            path: &'a PathBuf,
            last_change: u64,
            bytes: u64,
            reclaimable: u64,
            unsaved_work: bool,
        }
        let rows: Vec<Row> = idx
            .iter()
            .enumerate()
            .map(|(k, &i)| Row {
                name: &projects[i].name,
                path: &projects[i].path,
                last_change: analyses[i].newest,
                bytes: analyses[i].bytes,
                reclaimable: analyses[i].reclaimable(),
                unsaved_work: git.iter().any(|(j, s)| *j == k && s.at_risk()),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    let days = age / 86400;
    ui::title("stale", &format!("untouched for {days}+ days"));
    if idx.is_empty() {
        println!(
            "  {} Every project was touched in the last {days} days.",
            style("✓").green().bold()
        );
        println!();
        return Ok(());
    }
    let mut t = Table::new(&[
        ("PROJECT", Align::Left),
        ("TYPE", Align::Left),
        ("LAST CHANGE", Align::Left),
        ("SIZE", Align::Right),
        ("REBUILDABLE", Align::Right),
        ("GIT", Align::Left),
        ("PATH", Align::Left),
    ])
    .flex(6);
    for (k, &i) in idx.iter().enumerate() {
        let (p, a) = (&projects[i], &analyses[i]);
        let g = match git.iter().find(|(j, _)| *j == k) {
            Some((_, s)) if s.at_risk() => style("unsaved work").red().to_string(),
            Some(_) => style("safe").green().to_string(),
            None if p.git => style("?").dim().to_string(),
            None => style("no git").yellow().to_string(),
        };
        t.row(vec![
            style(&p.label).bold().to_string(),
            style(kinds_label(&p.kinds)).cyan().to_string(),
            ui::ago_c(a.newest),
            ui::bytes_c(a.bytes),
            ui::bytes_c(a.reclaimable()),
            g,
            style(ui::short_path(&p.path)).dim().to_string(),
        ]);
    }
    t.print();
    println!();
    let total: u64 = idx.iter().map(|&i| analyses[i].bytes).sum();
    let recl: u64 = idx.iter().map(|&i| analyses[i].reclaimable()).sum();
    println!(
        "  {} stale projects use {} · {} of it is rebuildable",
        style(idx.len()).bold(),
        style(ui::bytes(total)).bold(),
        style(ui::bytes(recl)).yellow().bold()
    );
    if recl > 0 {
        ui::hint(&format!(
            "Review what could go (you pick, nothing preselected): {}",
            ui::cmd(&format!("rscan clean --older-than {days}d"))
        ));
    }
    ui::hint("Done with one for good? Push it (\"safe\" above) and delete or archive the folder.");
    println!();
    Ok(())
}
