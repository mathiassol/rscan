//! Disk usage breakdown. One parallel pass collects: the size tree, the
//! largest files, usage per file type, and regeneratable folders.

use super::Ctx;
use crate::config::normalize;
use crate::fsx::{self, Kind, Listing};
use crate::rules::{self, Rule};
use crate::ui::{self, Align, Counter, SpinMode, Spinner, Table};
use anyhow::{Result, bail};
use console::style;
use rayon::prelude::*;
use serde::Serialize;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;
use thread_local::ThreadLocal;

#[derive(Serialize, Default)]
pub struct Node {
    pub name: String,
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

#[derive(Default)]
struct Acc {
    top: BinaryHeap<Reverse<(u64, PathBuf)>>,
    exts: HashMap<String, (u64, u64)>,
    hogs: Vec<(PathBuf, &'static Rule, u64)>,
    cloud_bytes: u64,
    buf: String,
}

struct Walker<'a> {
    max_depth: usize,
    top_n: usize,
    tl: ThreadLocal<RefCell<Acc>>,
    counter: &'a Counter,
}

impl Walker<'_> {
    fn rec(
        &self,
        path: &Path,
        name: String,
        depth: usize,
        in_artifact: bool,
        name_rule: Option<&'static Rule>,
    ) -> Node {
        let Ok(entries) = fsx::read_dir(path, true) else {
            self.counter.errors.fetch_add(1, Relaxed);
            return Node {
                name,
                ..Default::default()
            };
        };
        let listing = Listing::new(&entries);
        // Is this folder itself regeneratable (by name+marker or by its contents)?
        let rule = if in_artifact {
            None
        } else {
            name_rule.or_else(|| {
                if depth > 0 {
                    rules::match_content(&listing, path)
                } else {
                    None
                }
            })
        };
        let in_artifact = in_artifact || rule.is_some();
        let mut node = Node {
            name,
            dirs: 1,
            ..Default::default()
        };
        let mut subdirs: Vec<(usize, Option<&'static Rule>)> = Vec::new();
        {
            let acc = self.tl.get_or_default();
            let mut acc = acc.borrow_mut();
            let acc = &mut *acc;
            for (i, e) in entries.iter().enumerate() {
                match e.kind {
                    Kind::File => {
                        node.bytes += e.size;
                        node.files += 1;
                        if e.cloud {
                            acc.cloud_bytes += e.size;
                        }
                        // top-N largest files
                        if acc.top.len() < self.top_n {
                            acc.top.push(Reverse((e.size, path.join(&e.name))));
                        } else if acc.top.peek().is_some_and(|m| e.size > m.0.0) {
                            acc.top.pop();
                            acc.top.push(Reverse((e.size, path.join(&e.name))));
                        }
                        // per-extension totals (reusing one buffer)
                        let n = e.name_str();
                        let ext = match n.rfind('.') {
                            Some(p) if p > 0 && n.len() - p <= 10 => &n[p + 1..],
                            _ => "",
                        };
                        acc.buf.clear();
                        acc.buf.push_str(ext);
                        acc.buf.make_ascii_lowercase();
                        if let Some(v) = acc.exts.get_mut(acc.buf.as_str()) {
                            v.0 += 1;
                            v.1 += e.size;
                        } else {
                            acc.exts.insert(acc.buf.clone(), (1, e.size));
                        }
                    }
                    Kind::Dir => subdirs.push((i, None)),
                    _ => {}
                }
            }
        }
        self.counter.files.fetch_add(node.files, Relaxed);
        self.counter.bytes.fetch_add(node.bytes, Relaxed);

        if !in_artifact {
            for (i, rule) in subdirs.iter_mut() {
                let n = entries[*i].name_str();
                if rules::maybe_artifact(n) {
                    *rule = rules::match_name(n, &listing);
                }
            }
        }

        let children: Vec<Node> = subdirs
            .par_iter()
            .map(|&(i, rule)| {
                let e = &entries[i];
                self.rec(
                    &path.join(&e.name),
                    e.name.to_string_lossy().into_owned(),
                    depth + 1,
                    in_artifact,
                    rule,
                )
            })
            .collect();
        for c in &children {
            node.bytes += c.bytes;
            node.files += c.files;
            node.dirs += c.dirs;
        }
        if let Some(r) = rule {
            self.tl
                .get_or_default()
                .borrow_mut()
                .hogs
                .push((path.to_path_buf(), r, node.bytes));
        }
        if depth < self.max_depth {
            node.children = children;
            node.children.sort_by_key(|c| Reverse(c.bytes));
        }
        node
    }
}

fn ext_category(ext: &str) -> &'static str {
    match ext {
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" => "video",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "raw" | "cr2" | "nef" | "psd"
        | "tif" | "tiff" | "bmp" => "image",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => "audio",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "zst" | "bz2" | "tgz" => "archive",
        "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "qcow2" | "dmg" => "disk image",
        "exe" | "dll" | "msi" | "so" | "dylib" | "sys" | "appx" | "msix" => "binary",
        "pdb" | "obj" | "o" | "a" | "lib" | "rlib" | "rmeta" | "pch" | "ipch" | "class" | "jar"
        | "pyc" => "build",
        "pdf" | "docx" | "xlsx" | "pptx" | "doc" | "xls" | "ppt" => "document",
        "log" | "etl" | "dmp" | "tmp" => "log/temp",
        "pak" | "uasset" | "umap" | "bundle" | "assets" | "unitypackage" | "fbx" | "blend" => {
            "game asset"
        }
        "db" | "sqlite" | "mdf" | "ldf" | "edb" => "database",
        _ => "",
    }
}

pub fn run(ctx: &Ctx, path: Option<PathBuf>, depth: usize, top: usize) -> Result<()> {
    let root = normalize(&match path {
        Some(p) => p,
        None => std::env::current_dir()?,
    });
    if !root.is_dir() {
        bail!("{} is not a folder", root.display());
    }
    let started = Instant::now();
    let counter = Counter::new();
    let sp = Spinner::start("Scanning", Some(counter.clone()), SpinMode::Files);
    let walker = Walker {
        max_depth: depth.max(1),
        top_n: top,
        tl: ThreadLocal::new(),
        counter: &counter,
    };
    let name = root.display().to_string();
    let tree = walker.rec(&root, name, 0, false, None);
    sp.finish();
    let elapsed = started.elapsed();

    // merge thread-locals
    let mut top_files: Vec<(u64, PathBuf)> = Vec::new();
    let mut exts: HashMap<String, (u64, u64)> = HashMap::new();
    let mut hogs: Vec<(PathBuf, &'static Rule, u64)> = Vec::new();
    let mut cloud = 0u64;
    for acc in walker.tl.into_iter() {
        let acc = acc.into_inner();
        top_files.extend(acc.top.into_iter().map(|r| r.0));
        for (k, v) in acc.exts {
            let e = exts.entry(k).or_default();
            e.0 += v.0;
            e.1 += v.1;
        }
        hogs.extend(acc.hogs);
        cloud += acc.cloud_bytes;
    }
    top_files.sort_by_key(|f| Reverse(f.0));
    top_files.truncate(top);
    let mut exts: Vec<(String, u64, u64)> = exts.into_iter().map(|(k, v)| (k, v.0, v.1)).collect();
    exts.sort_by_key(|e| Reverse(e.2));
    hogs.sort_by_key(|h| Reverse(h.2));
    let errors = counter.errors.load(Relaxed);

    if ctx.json {
        #[derive(Serialize)]
        struct Out<'a> {
            path: &'a Path,
            seconds: f64,
            tree: &'a Node,
            largest_files: Vec<(&'a Path, u64)>,
            by_extension: Vec<(&'a str, u64, u64)>,
            regeneratable: Vec<(&'a Path, &'static str, u64)>,
            unreadable_folders: u64,
        }
        let out = Out {
            path: &root,
            seconds: elapsed.as_secs_f64(),
            tree: &tree,
            largest_files: top_files.iter().map(|(s, p)| (p.as_path(), *s)).collect(),
            by_extension: exts
                .iter()
                .take(50)
                .map(|(e, c, b)| (e.as_str(), *c, *b))
                .collect(),
            regeneratable: hogs
                .iter()
                .map(|(p, r, b)| (p.as_path(), r.eco, *b))
                .collect(),
            unreadable_folders: errors,
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    ui::title("scan", &ui::short_path(&root));
    let rate = tree.files as f64 / elapsed.as_secs_f64().max(0.001);
    println!(
        "  {}  {}",
        style(ui::bytes(tree.bytes)).cyan().bold(),
        style(format!(
            "{} files · {} folders · scanned in {} ({}/s)",
            ui::num(tree.files),
            ui::num(tree.dirs.saturating_sub(1)),
            ui::duration(elapsed),
            ui::num(rate as u64)
        ))
        .dim()
    );
    println!();

    // ── tree ──
    let mut t = Table::new(&[
        ("SIZE", Align::Right),
        ("SHARE", Align::Left),
        ("FILES", Align::Right),
        ("FOLDER", Align::Left),
    ])
    .flex(3);
    // Shares are always relative to the scanned total so nested bars compare honestly.
    fn add_rows(
        t: &mut Table,
        n: &Node,
        parent_bytes: u64,
        indent: usize,
        top: usize,
        files_here: u64,
    ) {
        let shown: Vec<&Node> = n.children.iter().take(top).collect();
        for c in &shown {
            let share = ui::pct(c.bytes, parent_bytes);
            t.row(vec![
                ui::bytes_c(c.bytes),
                format!(
                    "{} {}",
                    ui::bar(share / 100.0, 14),
                    style(format!("{share:>5.1}%")).dim()
                ),
                style(ui::num(c.files)).dim().to_string(),
                format!("{}{}", "  ".repeat(indent), style(&c.name).bold()),
            ]);
            if !c.children.is_empty() {
                let own: u64 = c.bytes - c.children.iter().map(|x| x.bytes).sum::<u64>();
                add_rows(t, c, parent_bytes, indent + 1, top.min(6), own);
            }
        }
        let rest: Vec<&Node> = n.children.iter().skip(top).collect();
        if !rest.is_empty() {
            let b: u64 = rest.iter().map(|r| r.bytes).sum();
            t.row(vec![
                style(ui::bytes(b)).dim().to_string(),
                String::new(),
                String::new(),
                style(format!(
                    "{}… {} more folders",
                    "  ".repeat(indent),
                    rest.len()
                ))
                .dim()
                .to_string(),
            ]);
        }
        if files_here > 0 && indent == 0 {
            let share = ui::pct(files_here, parent_bytes);
            t.row(vec![
                ui::bytes_c(files_here),
                format!(
                    "{} {}",
                    ui::bar(share / 100.0, 14),
                    style(format!("{share:>5.1}%")).dim()
                ),
                String::new(),
                style("(files in this folder)").dim().to_string(),
            ]);
        }
    }
    let own_files: u64 = tree.bytes - tree.children.iter().map(|c| c.bytes).sum::<u64>();
    add_rows(&mut t, &tree, tree.bytes, 0, top, own_files);
    t.print();
    println!();

    // ── largest files ──
    if !top_files.is_empty() {
        println!("  {}", style("Largest files").bold());
        let mut t = Table::new(&[("SIZE", Align::Right), ("FILE", Align::Left)]).flex(1);
        for (s, p) in &top_files {
            let rel = p.strip_prefix(&root).unwrap_or(p);
            t.row(vec![ui::bytes_c(*s), rel.display().to_string()]);
        }
        t.print();
        println!();
    }

    // ── by type ──
    if !exts.is_empty() {
        println!("  {}", style("By file type").bold());
        let mut t = Table::new(&[
            ("SIZE", Align::Right),
            ("SHARE", Align::Left),
            ("FILES", Align::Right),
            ("TYPE", Align::Left),
        ]);
        for (e, c, b) in exts.iter().take(top.min(10)) {
            let share = ui::pct(*b, tree.bytes);
            let label = if e.is_empty() {
                "(no extension)".to_string()
            } else {
                format!(".{e}")
            };
            let cat = ext_category(e);
            t.row(vec![
                ui::bytes_c(*b),
                format!(
                    "{} {}",
                    ui::bar(share / 100.0, 14),
                    style(format!("{share:>5.1}%")).dim()
                ),
                style(ui::num(*c)).dim().to_string(),
                format!("{} {}", style(label).bold(), style(cat).dim()),
            ]);
        }
        t.print();
        println!();
    }

    // ── regeneratable ──
    if !hogs.is_empty() {
        let total: u64 = hogs.iter().map(|h| h.2).sum();
        println!(
            "  {} {} in {} folders (dependencies, build output, caches)",
            style("Rebuildable").bold(),
            style(ui::bytes(total)).yellow().bold(),
            hogs.len()
        );
        let mut t = Table::new(&[
            ("SIZE", Align::Right),
            ("FOR", Align::Left),
            ("FOLDER", Align::Left),
        ])
        .flex(2);
        for (p, r, b) in hogs.iter().take(5) {
            let rel = p.strip_prefix(&root).unwrap_or(p);
            t.row(vec![
                ui::bytes_c(*b),
                r.eco.to_string(),
                rel.display().to_string(),
            ]);
        }
        t.print();
        ui::hint(&format!(
            "Review and pick (nothing is deleted without confirmation): {}",
            ui::cmd(&format!("rscan clean \"{}\"", root.display()))
        ));
        println!();
    }

    if cloud > 0 {
        println!(
            "  {}",
            style(format!(
                "{} of this is online-only (cloud files, not using local disk)",
                ui::bytes(cloud)
            ))
            .dim()
        );
    }
    if errors > 0 {
        println!(
            "  {}",
            style(format!(
                "{} folders could not be read (permissions)",
                ui::num(errors)
            ))
            .dim()
        );
    }
    if cloud > 0 || errors > 0 {
        println!();
    }
    Ok(())
}
