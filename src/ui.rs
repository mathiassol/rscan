//! Terminal presentation: formatting, tables, spinners.

use console::{Term, measure_text_width, style};
use indicatif::{ProgressBar, ProgressStyle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static QUIET: OnceLock<bool> = OnceLock::new();

/// Machine-readable mode: no spinners, no decoration on stderr.
pub fn set_quiet(q: bool) {
    let _ = QUIET.set(q);
}
pub fn quiet() -> bool {
    *QUIET.get().unwrap_or(&false)
}

// ── numbers ─────────────────────────────────────────────────────────────

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else if v >= 10.0 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{v:.2} {}", UNITS[i])
    }
}

/// Bytes, coloured by how much they matter.
pub fn bytes_c(n: u64) -> String {
    let s = bytes(n);
    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;
    if n >= 10 * GB {
        style(s).red().bold().to_string()
    } else if n >= GB {
        style(s).yellow().bold().to_string()
    } else if n >= 100 * MB {
        style(s).yellow().to_string()
    } else if n == 0 {
        style("—").dim().to_string()
    } else {
        s
    }
}

pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

// ── time ────────────────────────────────────────────────────────────────

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn ago(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let d = now_secs().saturating_sub(secs);
    let plural = |n: u64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match d {
        0..60 => "just now".into(),
        60..3600 => plural(d / 60, "min"),
        3600..86400 => plural(d / 3600, "hour"),
        86400..172800 => "yesterday".into(),
        172800..2_592_000 => plural(d / 86400, "day"),
        2_592_000..31_536_000 => plural(d / 2_592_000, "month"),
        _ => {
            let y = d as f64 / 31_536_000.0;
            if y < 2.0 {
                "1 year ago".into()
            } else {
                format!("{y:.0} years ago")
            }
        }
    }
}

pub fn ago_c(secs: u64) -> String {
    let s = ago(secs);
    let d = now_secs().saturating_sub(secs);
    if secs == 0 {
        style(s).dim().to_string()
    } else if d < 7 * 86400 {
        style(s).green().to_string()
    } else if d < 90 * 86400 {
        s
    } else if d < 365 * 86400 {
        style(s).yellow().to_string()
    } else {
        style(s).red().to_string()
    }
}

pub fn date(secs: u64) -> String {
    // civil-from-days (Howard Hinnant) – avoids a chrono dependency.
    let days = (secs / 86400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

// ── paths ───────────────────────────────────────────────────────────────

pub fn home() -> Option<std::path::PathBuf> {
    dirs::home_dir()
}

/// `C:\Users\me\projects\x` → `~\projects\x`
pub fn short_path(p: &Path) -> String {
    let s = p.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    if let Some(h) = home() {
        let h = h.display().to_string();
        // `get` (not indexing): the cut may fall inside a multi-byte char (`ø`).
        if let (Some(head), Some(rest)) = (s.get(..h.len()), s.get(h.len()..))
            && head.eq_ignore_ascii_case(&h)
            && (rest.is_empty() || rest.starts_with(['/', '\\']))
        {
            return format!("~{rest}");
        }
    }
    s
}

// ── drawing ─────────────────────────────────────────────────────────────

pub fn term_width() -> usize {
    Term::stdout()
        .size_checked()
        .map_or(120, |(_, w)| w as usize)
        .max(40)
}

/// Horizontal bar using eighth-blocks for sub-character precision.
pub fn bar(frac: f64, width: usize) -> String {
    const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let frac = frac.clamp(0.0, 1.0);
    let eighths = (frac * width as f64 * 8.0).round() as usize;
    let mut s = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        s.push(PARTS[eighths % 8]);
    }
    let used = measure_text_width(&s);
    let pad = " ".repeat(width.saturating_sub(used));
    format!("{}{}", style(s).cyan(), style(pad).dim())
}

pub fn title(cmd: &str, subtitle: &str) {
    if quiet() {
        return;
    }
    println!();
    println!(
        "  {} {}  {}",
        style("◆").cyan().bold(),
        style(format!("rscan {cmd}").trim_end().to_string()).bold(),
        style(subtitle).dim()
    );
    println!();
}

pub fn hint(text: &str) {
    if quiet() {
        return;
    }
    println!("  {} {}", style("→").cyan(), text);
}

pub fn warn(text: &str) {
    eprintln!("  {} {}", style("!").yellow().bold(), text);
}

pub fn cmd(s: &str) -> String {
    style(s).cyan().bold().to_string()
}

/// Truncate to `max` columns keeping the end (paths are more useful by their tail).
pub fn truncate_left(s: &str, max: usize) -> String {
    let w = measure_text_width(s);
    if w <= max || max < 4 {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let keep = max - 1;
    let tail: String = chars[chars.len().saturating_sub(keep)..].iter().collect();
    format!("…{tail}")
}

pub fn truncate_right(s: &str, max: usize) -> String {
    console::truncate_str(s, max, "…").to_string()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Right,
}

/// Minimal borderless table. One column may be "flex": it is truncated (from
/// the left, so path tails stay visible) to fit the terminal.
pub struct Table {
    headers: Vec<(String, Align)>,
    rows: Vec<Vec<String>>,
    flex: Option<usize>,
}

impl Table {
    pub fn new(headers: &[(&str, Align)]) -> Self {
        Self {
            headers: headers.iter().map(|(h, a)| (h.to_string(), *a)).collect(),
            rows: Vec::new(),
            flex: None,
        }
    }
    pub fn flex(mut self, col: usize) -> Self {
        self.flex = Some(col);
        self
    }
    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn print(&self) {
        let n = self.headers.len();
        let mut widths: Vec<usize> = self
            .headers
            .iter()
            .map(|(h, _)| measure_text_width(h))
            .collect();
        for r in &self.rows {
            for (i, c) in r.iter().enumerate().take(n) {
                widths[i] = widths[i].max(measure_text_width(c));
            }
        }
        let indent = 2;
        let gap = 2;
        let total: usize = indent + widths.iter().sum::<usize>() + gap * (n.saturating_sub(1));
        let tw = term_width();
        if let Some(f) = self.flex
            && total > tw
        {
            let over = total - tw;
            widths[f] = widths[f].saturating_sub(over).max(12);
        }
        let render = |cells: &[String], header: bool| {
            let mut line = " ".repeat(indent);
            for i in 0..n {
                let raw = cells.get(i).map(String::as_str).unwrap_or("");
                let cell = if Some(i) == self.flex {
                    truncate_left(raw, widths[i])
                } else {
                    raw.to_string()
                };
                let w = measure_text_width(&cell);
                let pad = " ".repeat(widths[i].saturating_sub(w));
                let cell = if header {
                    style(cell).dim().to_string()
                } else {
                    cell
                };
                let last = i + 1 == n;
                match self.headers[i].1 {
                    Align::Left if last => line.push_str(&cell),
                    Align::Left => {
                        line.push_str(&cell);
                        line.push_str(&pad);
                    }
                    Align::Right => {
                        line.push_str(&pad);
                        line.push_str(&cell);
                    }
                }
                if !last {
                    line.push_str(&" ".repeat(gap));
                }
            }
            println!("{}", line.trim_end());
        };
        let hdr: Vec<String> = self.headers.iter().map(|(h, _)| h.clone()).collect();
        render(&hdr, true);
        for r in &self.rows {
            render(r, false);
        }
    }
}

// ── progress ────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct Counter {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub found: AtomicU64,
}

impl Counter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

pub struct Spinner {
    pb: ProgressBar,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

pub enum SpinMode {
    /// "12,345 files · 3.2 GB"
    Files,
    /// "found 12 projects · 3,456 folders"
    Found(&'static str),
    Plain,
}

impl Spinner {
    pub fn start(label: &str, counter: Option<Arc<Counter>>, mode: SpinMode) -> Self {
        let visible = !quiet() && Term::stderr().is_term();
        let pb = if visible {
            ProgressBar::new_spinner()
        } else {
            ProgressBar::hidden()
        };
        pb.set_style(
            ProgressStyle::with_template("  {spinner:.cyan} {prefix:.bold} {msg:.dim}")
                .unwrap()
                .tick_strings(&["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "✓"]),
        );
        pb.set_prefix(label.to_string());
        pb.enable_steady_tick(Duration::from_millis(80));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = counter.filter(|_| visible).map(|c| {
            let pb = pb.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                while !stop.load(Relaxed) {
                    let msg = match mode {
                        SpinMode::Files => format!(
                            "{} files · {} · {:.1}s",
                            num(c.files.load(Relaxed)),
                            bytes(c.bytes.load(Relaxed)),
                            started.elapsed().as_secs_f64()
                        ),
                        SpinMode::Found(what) => format!(
                            "{} {what} · {} folders",
                            num(c.found.load(Relaxed)),
                            num(c.dirs.load(Relaxed))
                        ),
                        SpinMode::Plain => String::new(),
                    };
                    pb.set_message(msg);
                    std::thread::sleep(Duration::from_millis(60));
                }
            })
        });
        Self { pb, stop, handle }
    }

    pub fn set_label(&self, label: &str) {
        self.pb.set_prefix(label.to_string());
    }

    pub fn finish(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.pb.finish_and_clear();
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

pub fn progress_bar(len: u64, label: &str) -> ProgressBar {
    let pb = if quiet() || !Term::stderr().is_term() {
        ProgressBar::hidden()
    } else {
        ProgressBar::new(len)
    };
    pb.set_style(
        ProgressStyle::with_template(
            "  {prefix:.bold} [{bar:30.cyan/blue}] {binary_bytes}/{binary_total_bytes}  {msg:.dim}",
        )
        .unwrap()
        .progress_chars("━╸ "),
    );
    pb.set_prefix(label.to_string());
    pb
}
