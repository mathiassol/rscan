use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

const ABOUT: &str = "Find, measure and clean up your development projects — fast.";

const AFTER: &str = "\
Examples:
  rscan                      Dashboard: all projects, space, risks
  rscan projects             List every project on this machine
  rscan size                 Lines of code in the current project
  rscan size --all           Rank all projects by lines of code
  rscan clean                Pick projects to clean (interactive, nothing preselected)
  rscan clean -n             Preview what is rebuildable, delete nothing
  rscan protect my-game      Make sure rscan never touches a project
  rscan scan C:\\             Lightning-fast disk usage breakdown
  rscan status               Uncommitted / unpushed work everywhere
  cd (rscan path myapp)      Jump to a project by name";

#[derive(Parser)]
#[command(name = "rscan", bin_name = "rscan", version, about = ABOUT, after_help = AFTER, max_term_width = 100)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,

    /// Search these folders for projects instead of the configured roots
    #[arg(short = 'r', long = "root", global = true, value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// Output JSON instead of tables (for scripts)
    #[arg(long, global = true)]
    pub json: bool,

    /// Disable colours
    #[arg(long, global = true)]
    pub no_color: bool,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// List all development projects
    #[command(visible_aliases = ["ls", "p"])]
    Projects {
        /// Only show projects whose name contains this text
        filter: Option<String>,
        /// Sort order
        #[arg(short, long, value_enum, default_value_t = SortBy::Name)]
        sort: SortBy,
        /// Skip size/activity analysis (instant)
        #[arg(short, long)]
        quick: bool,
    },

    /// Count real lines of code (no blanks, comments, generated or vendored files)
    #[command(visible_alias = "loc")]
    Size {
        /// Project name or path (default: current folder)
        target: Option<String>,
        /// Rank every project by lines of code
        #[arg(short, long)]
        all: bool,
        /// Show every language instead of the top ones
        #[arg(short, long)]
        long: bool,
    },

    /// Pick projects and remove their rebuildable folders (interactive; source is never touched)
    Clean {
        /// Project names or paths (default: all projects)
        targets: Vec<String>,
        /// Only dependencies (node_modules, venvs, vendor, Pods…)
        #[arg(long)]
        deps: bool,
        /// Only build outputs (target, dist, bin/obj, Unity Library…)
        #[arg(long)]
        build: bool,
        /// Only caches (__pycache__, .gradle, .pytest_cache…)
        #[arg(long)]
        cache: bool,
        /// Only projects untouched for this long (e.g. 30d, 6w, 3m, 1y)
        #[arg(short, long, value_name = "AGE", value_parser = parse_age)]
        older_than: Option<u64>,
        /// Ignore folders smaller than this (e.g. 10M, 1G)
        #[arg(long, value_name = "SIZE", value_parser = parse_size)]
        min_size: Option<u64>,
        /// Show what would be deleted, delete nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Don't ask: clean everything listed (scripts; protected projects still skipped)
        #[arg(short, long)]
        yes: bool,
        /// Plain text prompts instead of the interactive screen
        #[arg(long)]
        plain: bool,
        /// Move to the Recycle Bin / Trash instead of deleting (slower)
        #[arg(long)]
        trash: bool,
    },

    /// Lightning-fast disk usage breakdown of any folder or drive
    #[command(visible_alias = "du")]
    Scan {
        /// Folder or drive to scan (default: current folder)
        path: Option<PathBuf>,
        /// Tree depth to display
        #[arg(short, long, default_value_t = 1)]
        depth: usize,
        /// How many entries to show per section
        #[arg(short, long, default_value_t = 12)]
        top: usize,
    },

    /// Projects you haven't touched in a while, and what they cost you
    Stale {
        /// Untouched for at least this long (default: config stale_days)
        #[arg(short, long, value_name = "AGE", value_parser = parse_age)]
        older_than: Option<u64>,
    },

    /// Git health of every repo: uncommitted, unpushed, local-only work
    #[command(visible_alias = "git")]
    Status {
        /// Also list clean repositories
        #[arg(short, long)]
        all: bool,
    },

    /// Find duplicate files wasting space
    Dupes {
        /// Folder to search (default: current folder)
        path: Option<PathBuf>,
        /// Ignore files smaller than this
        #[arg(short, long, default_value = "1M", value_parser = parse_size)]
        min_size: u64,
        /// How many duplicate groups to show
        #[arg(short, long, default_value_t = 15)]
        top: usize,
    },

    /// Print a project's path by (fuzzy) name — `cd (rscan path api)`
    Path {
        /// Part of the project name
        query: String,
    },

    /// Show or change settings (search roots, depth…)
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },

    /// Never let `rscan clean` touch these projects (no args: list protected)
    Protect {
        /// Project names or paths
        targets: Vec<String>,
    },

    /// Remove protection from projects
    Unprotect {
        /// Project names or paths
        #[arg(required = true)]
        targets: Vec<String>,
    },

    /// What `rscan clean` removed, and when
    History {
        /// How many entries to show
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: usize,
    },

    /// Update rscan to the latest GitHub release
    Update {
        /// Only check, don't install
        #[arg(short, long)]
        check: bool,
    },

    /// Generate shell completions
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Internal: background version check
    #[command(name = "__update-check", hide = true)]
    UpdateCheckWorker,
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Show current settings
    Show,
    /// Add a folder to search for projects
    Add { path: PathBuf },
    /// Remove a search folder
    Remove { path: PathBuf },
    /// Print the config file location
    Path,
    /// Reset to defaults
    Reset,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum SortBy {
    Name,
    Size,
    Recent,
    Reclaimable,
}

/// "30d", "6w", "3m", "1y", "12h", plain number = days → seconds.
pub fn parse_age(s: &str) -> Result<u64, String> {
    let s = s.trim().to_lowercase();
    let (num, unit) = s.split_at(
        s.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(s.len()),
    );
    let n: f64 = num
        .parse()
        .map_err(|_| format!("invalid age '{s}' (try 30d, 6m, 1y)"))?;
    let mult = match unit.trim() {
        "" | "d" | "day" | "days" => 86400.0,
        "h" | "hour" | "hours" => 3600.0,
        "w" | "week" | "weeks" => 7.0 * 86400.0,
        "m" | "mo" | "month" | "months" => 30.0 * 86400.0,
        "y" | "year" | "years" => 365.0 * 86400.0,
        u => return Err(format!("unknown unit '{u}' (use h, d, w, m, y)")),
    };
    Ok((n * mult) as u64)
}

/// "500K", "10M", "1.5G", "100MB", plain number = bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim().to_uppercase();
    let (num, unit) = s.split_at(
        s.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(s.len()),
    );
    let n: f64 = num
        .parse()
        .map_err(|_| format!("invalid size '{s}' (try 500K, 10M, 1G)"))?;
    let mult: f64 = match unit.trim().trim_end_matches("IB").trim_end_matches('B') {
        "" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        u => return Err(format!("unknown unit '{u}' (use K, M, G, T)")),
    };
    Ok((n * mult) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ages() {
        assert_eq!(parse_age("30d").unwrap(), 30 * 86400);
        assert_eq!(parse_age("2w").unwrap(), 14 * 86400);
        assert_eq!(parse_age("90").unwrap(), 90 * 86400);
        assert!(parse_age("3x").is_err());
    }
    #[test]
    fn sizes() {
        assert_eq!(parse_size("1M").unwrap(), 1 << 20);
        assert_eq!(parse_size("1.5GB").unwrap(), 1_610_612_736);
        assert_eq!(parse_size("512").unwrap(), 512);
        assert_eq!(parse_size("2KiB").unwrap(), 2048);
    }
}
