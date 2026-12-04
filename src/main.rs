mod cli;
mod cmd;
mod config;
mod fsx;
mod git;
mod rules;
mod ui;
mod update;
mod walk;

use clap::{CommandFactory, Parser};
use cli::{Cli, Cmd};

fn main() {
    let cli = Cli::parse();

    if cli.no_color || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
    }
    ui::set_quiet(cli.json);

    // Benchmarked on NTFS and ext4: directory enumeration scales up to ~8–12
    // threads, beyond that kernel directory locks make it *slower*.
    // Bigger stacks for deep trees (node_modules). Override: RSCAN_THREADS.
    let cores = std::thread::available_parallelism().map_or(8, |n| n.get());
    let threads = std::env::var("RSCAN_THREADS")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(cores.clamp(4, 12));
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .stack_size(16 << 20)
        .build_global();

    if let Err(e) = run(cli) {
        eprintln!("  {} {e:#}", console::style("error:").red().bold());
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    if matches!(cli.cmd, Some(Cmd::UpdateCheckWorker)) {
        update::background_worker();
        return Ok(());
    }
    let cfg = config::Config::load()?;
    // Interactive, human-facing commands get the (non-blocking) update notice.
    // Scripts never do: JSON output, `rscan path` (used in `cd $(…)`), completions.
    let notice = !cli.json
        && !matches!(
            cli.cmd,
            Some(Cmd::Path { .. } | Cmd::Completions { .. } | Cmd::Update { .. })
        );
    if notice {
        update::background_check(&cfg);
    }
    let ctx = cmd::Ctx::new(cfg, &cli.roots, cli.json);
    let result = dispatch(cli, &ctx);
    if notice && result.is_ok() {
        update::notify(&ctx.cfg);
    }
    result
}

fn dispatch(cli: Cli, ctx: &cmd::Ctx) -> anyhow::Result<()> {
    match cli.cmd {
        None => cmd::overview::run(ctx),
        Some(Cmd::Projects {
            filter,
            sort,
            quick,
        }) => cmd::projects::run(ctx, filter, sort, quick),
        Some(Cmd::Size { target, all, long }) => cmd::size::run(ctx, target, all, long),
        Some(Cmd::Clean {
            targets,
            deps,
            build,
            cache,
            older_than,
            min_size,
            dry_run,
            yes,
            trash,
            plain,
        }) => cmd::clean::run(
            ctx,
            cmd::clean::Opts {
                targets,
                deps,
                build,
                cache,
                older_than,
                min_size,
                dry_run,
                yes,
                trash,
                plain,
            },
        ),
        Some(Cmd::Scan { path, depth, top }) => cmd::scan::run(ctx, path, depth, top),
        Some(Cmd::Stale { older_than }) => cmd::stale::run(ctx, older_than),
        Some(Cmd::Status { all }) => cmd::status::run(ctx, all),
        Some(Cmd::Dupes {
            path,
            min_size,
            top,
        }) => cmd::dupes::run(ctx, path, min_size, top),
        Some(Cmd::Path { query }) => cmd::misc::path(ctx, &query),
        Some(Cmd::Config { action }) => cmd::misc::config(ctx, action),
        Some(Cmd::Protect { targets }) => cmd::misc::protect(ctx, &targets, true),
        Some(Cmd::Unprotect { targets }) => cmd::misc::protect(ctx, &targets, false),
        Some(Cmd::History { limit }) => cmd::misc::history(ctx, limit),
        Some(Cmd::Update { check }) => update::run(check, cli.json),
        Some(Cmd::UpdateCheckWorker) => Ok(()),
        Some(Cmd::Completions { shell }) => {
            clap_complete::generate(shell, &mut Cli::command(), "rscan", &mut std::io::stdout());
            Ok(())
        }
    }
}
