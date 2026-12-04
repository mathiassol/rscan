//! Duplicate file finder: size → 64 KiB head hash → full xxh3-128.
//! Hard links (same physical file) are not reported. Read-only.

use super::Ctx;
use crate::config::normalize;
use crate::fsx::{self, Kind, Listing};
use crate::rules;
use crate::ui::{self, Counter, SpinMode, Spinner};
use anyhow::Result;
use console::style;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

fn collect(dir: &Path, root: bool, min: u64, out: &Mutex<Vec<(u64, PathBuf)>>, c: &Counter) {
    let Ok(entries) = fsx::read_dir(dir, true) else {
        return;
    };
    let listing = Listing::new(&entries);
    // Copies inside build trees / venvs / node_modules are expected — skip them.
    if !root && rules::match_content(&listing, dir).is_some() {
        return;
    }
    let mut local = Vec::new();
    let mut subdirs = Vec::new();
    for e in &entries {
        match e.kind {
            Kind::File if e.size >= min && !e.cloud => local.push((e.size, dir.join(&e.name))),
            Kind::Dir => {
                let n = e.name_str();
                if n == ".git" {
                    continue;
                }
                if rules::maybe_artifact(n) && rules::match_name(n, &listing).is_some() {
                    continue;
                }
                subdirs.push(dir.join(&e.name));
            }
            _ => {}
        }
    }
    c.files.fetch_add(entries.len() as u64, Relaxed);
    if !local.is_empty() {
        out.lock().unwrap().extend(local);
    }
    subdirs
        .par_iter()
        .for_each(|d| collect(d, false, min, out, c));
}

fn head_hash(p: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    Some(xxh3_64(&buf[..n]))
}

fn full_hash(p: &Path) -> Option<u128> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => h.update(&buf[..k]),
            Err(_) => return None,
        }
    }
    Some(h.digest128())
}

/// Group paths by `key`, keep only groups with >1 member.
fn regroup<K: std::hash::Hash + Eq + Send>(
    groups: Vec<(u64, Vec<PathBuf>)>,
    key: impl Fn(&Path) -> Option<K> + Sync,
) -> Vec<(u64, Vec<PathBuf>)> {
    groups
        .into_par_iter()
        .flat_map_iter(|(size, paths)| {
            let mut m: HashMap<K, Vec<PathBuf>> = HashMap::new();
            let keyed: Vec<(Option<K>, PathBuf)> =
                paths.into_par_iter().map(|p| (key(&p), p)).collect();
            for (k, p) in keyed {
                if let Some(k) = k {
                    m.entry(k).or_default().push(p);
                }
            }
            m.into_values()
                .filter(|v| v.len() > 1)
                .map(move |v| (size, v))
        })
        .collect()
}

#[derive(Serialize)]
struct Group {
    size: u64,
    wasted: u64,
    files: Vec<PathBuf>,
}

pub fn run(ctx: &Ctx, path: Option<PathBuf>, min_size: u64, top: usize) -> Result<()> {
    let root = normalize(&match path {
        Some(p) => p,
        None => std::env::current_dir()?,
    });
    let c = Counter::new();
    let sp = Spinner::start("Indexing files", Some(c.clone()), SpinMode::Files);
    let files = Mutex::new(Vec::new());
    collect(&root, true, min_size.max(1), &files, &c);
    let files = files.into_inner().unwrap();
    let candidates = files.len();

    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for (s, p) in files {
        by_size.entry(s).or_default().push(p);
    }
    let groups: Vec<(u64, Vec<PathBuf>)> =
        by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    sp.set_label("Comparing contents");
    let groups = regroup(groups, head_hash);
    let groups = regroup(groups, full_hash);
    // Drop hard links: keep one path per physical file.
    let mut result: Vec<Group> = groups
        .into_par_iter()
        .filter_map(|(size, paths)| {
            let mut seen: Vec<same_file::Handle> = Vec::new();
            let mut uniq = Vec::new();
            for p in paths {
                match same_file::Handle::from_path(&p) {
                    Ok(h) if seen.contains(&h) => {}
                    Ok(h) => {
                        seen.push(h);
                        uniq.push(p);
                    }
                    Err(_) => uniq.push(p),
                }
            }
            (uniq.len() > 1).then(|| Group {
                size,
                wasted: size * (uniq.len() as u64 - 1),
                files: uniq,
            })
        })
        .collect();
    sp.finish();
    result.sort_by_key(|g| std::cmp::Reverse(g.wasted));
    let wasted: u64 = result.iter().map(|g| g.wasted).sum();

    if ctx.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    ui::title(
        "dupes",
        &format!(
            "{} · files ≥ {}",
            ui::short_path(&root),
            ui::bytes(min_size)
        ),
    );
    if result.is_empty() {
        println!(
            "  {} No duplicates among {} files.",
            style("✓").green().bold(),
            ui::num(candidates as u64)
        );
        println!();
        return Ok(());
    }
    for g in result.iter().take(top) {
        println!(
            "  {}  {}",
            style(format!("{} wasted", ui::bytes(g.wasted)))
                .yellow()
                .bold(),
            style(format!("{} copies × {}", g.files.len(), ui::bytes(g.size))).dim()
        );
        for f in &g.files {
            let rel = f.strip_prefix(&root).unwrap_or(f);
            println!(
                "    {}",
                ui::truncate_left(
                    &rel.display().to_string(),
                    ui::term_width().saturating_sub(6)
                )
            );
        }
        println!();
    }
    if result.len() > top {
        println!(
            "  {}",
            style(format!(
                "… and {} more groups (--top to show more)",
                result.len() - top
            ))
            .dim()
        );
    }
    println!(
        "  {} duplicate group{} · {} could be freed by keeping one copy of each",
        style(result.len()).bold(),
        if result.len() == 1 { "" } else { "s" },
        style(ui::bytes(wasted)).yellow().bold()
    );
    println!(
        "  {}",
        style(
            "rscan never deletes duplicates for you — review and remove the copies you don't need."
        )
        .dim()
    );
    println!();
    Ok(())
}
