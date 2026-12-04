use super::Ctx;
use crate::git::{self, RepoStatus};
use crate::ui::{self, Align, SpinMode, Spinner, Table};
use crate::walk::Project;
use anyhow::{Result, bail};
use console::style;
use rayon::prelude::*;
use serde::Serialize;
use std::path::PathBuf;

pub fn collect(projects: &[Project]) -> Vec<(usize, RepoStatus)> {
    projects
        .par_iter()
        .enumerate()
        .filter(|(_, p)| p.git)
        .filter_map(|(i, p)| git::status(&p.path).map(|s| (i, s)))
        .collect()
}

pub fn describe(s: &RepoStatus) -> Vec<String> {
    let mut out = Vec::new();
    if s.changed > 0 {
        out.push(style(format!("{} changed", s.changed)).yellow().to_string());
    }
    if s.untracked > 0 {
        out.push(style(format!("{} new", s.untracked)).yellow().to_string());
    }
    if s.ahead > 0 {
        out.push(
            style(format!("↑{} unpushed", s.ahead))
                .red()
                .bold()
                .to_string(),
        );
    }
    if s.behind > 0 {
        out.push(style(format!("↓{} behind", s.behind)).dim().to_string());
    }
    if !s.has_remote {
        out.push(style("no remote").red().to_string());
    } else if !s.has_upstream && !s.no_commits && !s.detached {
        out.push(style("branch not pushed").red().to_string());
    }
    if s.stashes > 0 {
        out.push(style(format!("{} stash", s.stashes)).magenta().to_string());
    }
    if out.is_empty() {
        out.push(style("clean").green().to_string());
    }
    out
}

pub fn run(ctx: &Ctx, all: bool) -> Result<()> {
    if !git::available() {
        bail!("git was not found on PATH");
    }
    let projects = ctx.discover();
    let sp = Spinner::start("Checking repositories", None, SpinMode::Plain);
    let mut statuses = collect(&projects);
    sp.finish();
    statuses
        .sort_by_key(|(_, s)| std::cmp::Reverse((s.at_risk(), s.ahead, s.changed + s.untracked)));

    if ctx.json {
        #[derive(Serialize)]
        struct Row<'a> {
            name: &'a str,
            path: &'a PathBuf,
            at_risk: bool,
            #[serde(flatten)]
            status: &'a RepoStatus,
        }
        let rows: Vec<Row> = statuses
            .iter()
            .map(|(i, s)| Row {
                name: &projects[*i].name,
                path: &projects[*i].path,
                at_risk: s.at_risk(),
                status: s,
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    ui::title(
        "status",
        &format!("git repositories in {}", ctx.roots_label()),
    );
    let risky = statuses.iter().filter(|(_, s)| s.at_risk()).count();
    let no_git = projects.iter().filter(|p| !p.git).count();

    let mut t = Table::new(&[
        ("PROJECT", Align::Left),
        ("BRANCH", Align::Left),
        ("STATE", Align::Left),
        ("LAST COMMIT", Align::Left),
        ("PATH", Align::Left),
    ])
    .flex(4);
    for (i, s) in &statuses {
        if !all && !s.at_risk() {
            continue;
        }
        let p = &projects[*i];
        t.row(vec![
            style(&p.label).bold().to_string(),
            style(ui::truncate_right(&s.branch, 24)).cyan().to_string(),
            describe(s).join(&style(" · ").dim().to_string()),
            ui::ago_c(s.last_commit),
            style(ui::short_path(&p.path)).dim().to_string(),
        ]);
    }
    if t.is_empty() {
        println!(
            "  {} All {} repositories are committed and pushed.",
            style("✓").green().bold(),
            statuses.len()
        );
    } else {
        t.print();
    }
    println!();
    println!(
        "  {} repos · {} · {}",
        style(statuses.len()).bold(),
        if risky > 0 {
            style(format!(
                "{risky} with work that exists only on this machine"
            ))
            .red()
            .bold()
            .to_string()
        } else {
            style("nothing at risk".to_string()).green().to_string()
        },
        style(format!("{no_git} projects without git")).dim()
    );
    if !all && risky < statuses.len() {
        ui::hint(&format!(
            "{} to include clean repos",
            ui::cmd("rscan status --all")
        ));
    }
    println!();
    Ok(())
}
