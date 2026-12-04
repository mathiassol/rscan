//! Interactive picker for `rscan clean`.
//!
//! Built for trust:
//!  * nothing is selected when it opens — every project is opt-in
//!  * the right pane shows exactly which folders a project loses and states
//!    that everything else stays; folders can be toggled one by one
//!  * protected projects (`p`) are locked and can't be selected
//!  * projects changed in the last few days are flagged as active
//!  * a final Y/N dialog (default: No) restates what will happen
//!
//! Keyboard and mouse both work: click rows/checkboxes, click the buttons in
//! the footer, scroll with the wheel.

use super::clean::Item;
use crate::config::Config;
use crate::rules::Category;
use crate::ui;
use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Row, Table, TableState, Wrap,
};
use std::path::PathBuf;

/// Changed within this many seconds = "active" (flagged in the list and the dialog).
const ACTIVE_SECS: u64 = 3 * 86400;

pub enum Outcome {
    Clean { items: Vec<Item>, trash: bool },
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Size,
    Recent,
    Type,
    Name,
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Sort::Size => Sort::Recent,
            Sort::Recent => Sort::Type,
            Sort::Type => Sort::Name,
            Sort::Name => Sort::Size,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Sort::Size => "size",
            Sort::Recent => "last change",
            Sort::Type => "type",
            Sort::Name => "name",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Projects,
    Folders,
}

#[derive(Clone, Copy, PartialEq)]
enum Click {
    Select,
    All,
    Sort,
    Reverse,
    Focus,
    Protect,
    Mode,
    Cat(usize),
    Clean,
    Quit,
    Yes,
    No,
}

struct Proj {
    label: String,
    path: PathBuf,
    kinds: String,
    newest: u64,
    items: Vec<usize>,
    protected: bool,
}

struct App {
    items: Vec<Item>,
    sel: Vec<bool>,
    projs: Vec<Proj>,
    view: Vec<usize>,
    cursor: usize,
    fcursor: usize,
    focus: Focus,
    sort: Sort,
    reverse: bool,
    show: [bool; 3],
    trash: bool,
    confirm: bool,
    done: Option<Outcome>,
    flash: Option<(String, bool)>,
    notes: Vec<String>,
    ptable: TableState,
    ftable: TableState,
    hits: Vec<(Rect, Click)>,
    prow_area: Rect,
    frow_area: Rect,
}

fn cat_ix(c: Category) -> usize {
    match c {
        Category::Deps => 0,
        Category::Build => 1,
        Category::Cache => 2,
    }
}

fn cat_color(c: Category) -> Color {
    match c {
        Category::Deps => Color::Magenta,
        Category::Build => Color::Blue,
        Category::Cache => Color::Green,
    }
}

const ACCENT: Color = Color::Cyan;
const DIM: Style = Style::new().fg(Color::DarkGray);

pub fn run(items: Vec<Item>, show: [bool; 3], trash: bool, notes: Vec<String>) -> Result<Outcome> {
    let mut app = App::new(items, show, trash, notes);
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let res = app.event_loop(&mut terminal);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    res
}

impl App {
    fn new(items: Vec<Item>, show: [bool; 3], trash: bool, notes: Vec<String>) -> Self {
        let mut projs: Vec<Proj> = Vec::new();
        for (i, it) in items.iter().enumerate() {
            match projs.iter_mut().find(|p| p.path == it.project_path) {
                Some(p) => p.items.push(i),
                None => projs.push(Proj {
                    label: it.project.clone(),
                    path: it.project_path.clone(),
                    kinds: it.kinds.clone(),
                    newest: it.project_newest,
                    items: vec![i],
                    protected: it.protected,
                }),
            }
        }
        for p in &mut projs {
            p.items.sort_by_key(|&i| std::cmp::Reverse(items[i].bytes));
        }
        let mut app = App {
            sel: vec![false; items.len()],
            items,
            projs,
            view: Vec::new(),
            cursor: 0,
            fcursor: 0,
            focus: Focus::Projects,
            sort: Sort::Size,
            reverse: false,
            show,
            trash,
            confirm: false,
            done: None,
            flash: None,
            notes,
            ptable: TableState::default(),
            ftable: TableState::default(),
            hits: Vec::new(),
            prow_area: Rect::default(),
            frow_area: Rect::default(),
        };
        app.rebuild_view(None);
        app
    }

    // ── model ───────────────────────────────────────────────────────────

    fn visible(&self, p: usize) -> Vec<usize> {
        self.projs[p]
            .items
            .iter()
            .copied()
            .filter(|&i| self.show[cat_ix(self.items[i].category)])
            .collect()
    }

    fn proj_bytes(&self, p: usize) -> u64 {
        self.visible(p).iter().map(|&i| self.items[i].bytes).sum()
    }

    /// (all selected, any selected) over the visible folders of a project.
    fn proj_state(&self, p: usize) -> (bool, bool) {
        let v = self.visible(p);
        let n = v.iter().filter(|&&i| self.sel[i]).count();
        (!v.is_empty() && n == v.len(), n > 0)
    }

    fn current(&self) -> Option<usize> {
        self.view.get(self.cursor).copied()
    }

    fn rebuild_view(&mut self, keep: Option<usize>) {
        let keep = keep.or_else(|| self.current());
        let mut view: Vec<usize> = (0..self.projs.len())
            .filter(|&p| !self.visible(p).is_empty())
            .collect();
        match self.sort {
            Sort::Size => view.sort_by_key(|&p| std::cmp::Reverse(self.proj_bytes(p))),
            Sort::Recent => view.sort_by_key(|&p| std::cmp::Reverse(self.projs[p].newest)),
            Sort::Type => view.sort_by(|&a, &b| {
                self.projs[a]
                    .kinds
                    .cmp(&self.projs[b].kinds)
                    .then(self.proj_bytes(b).cmp(&self.proj_bytes(a)))
            }),
            Sort::Name => view.sort_by_key(|&p| self.projs[p].label.to_lowercase()),
        }
        if self.reverse {
            view.reverse();
        }
        // Protected projects always sit at the bottom, out of the way.
        view.sort_by_key(|&p| self.projs[p].protected);
        self.view = view;
        self.cursor = keep
            .and_then(|k| self.view.iter().position(|&p| p == k))
            .unwrap_or(0)
            .min(self.view.len().saturating_sub(1));
        self.fcursor = 0;
    }

    fn selected(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| {
                self.sel[i] && self.show[cat_ix(self.items[i].category)] && !self.items[i].protected
            })
            .collect()
    }

    fn flash(&mut self, msg: impl Into<String>, warn: bool) {
        self.flash = Some((msg.into(), warn));
    }

    // ── actions ─────────────────────────────────────────────────────────

    fn toggle_project(&mut self, p: usize) {
        if self.projs[p].protected {
            let l = self.projs[p].label.clone();
            self.flash(
                format!("{l} is protected — press p to unprotect it first"),
                true,
            );
            return;
        }
        let (all, _) = self.proj_state(p);
        for i in self.visible(p) {
            self.sel[i] = !all;
        }
    }

    fn toggle_folder(&mut self, p: usize, k: usize) {
        if self.projs[p].protected {
            self.toggle_project(p);
            return;
        }
        if let Some(&i) = self.visible(p).get(k) {
            self.sel[i] = !self.sel[i];
        }
    }

    fn toggle_all(&mut self) {
        let candidates: Vec<usize> = self
            .view
            .iter()
            .filter(|&&p| !self.projs[p].protected)
            .flat_map(|&p| self.visible(p))
            .collect();
        let all = !candidates.is_empty() && candidates.iter().all(|&i| self.sel[i]);
        for i in candidates {
            self.sel[i] = !all;
        }
        let locked = self
            .view
            .iter()
            .filter(|&&p| self.projs[p].protected)
            .count();
        if !all && locked > 0 {
            self.flash(
                format!("Selected all — {locked} protected project(s) left out"),
                false,
            );
        }
    }

    fn toggle_protect(&mut self) {
        let Some(p) = self.current() else { return };
        let on = !self.projs[p].protected;
        let path = self.projs[p].path.clone();
        let label = self.projs[p].label.clone();
        // Persist immediately: protection outlives this session.
        let saved = Config::load().and_then(|mut cfg| {
            cfg.set_protected(&path, on);
            cfg.save()
        });
        if let Err(e) = saved {
            self.flash(format!("Couldn't save protection: {e}"), true);
            return;
        }
        self.projs[p].protected = on;
        for &i in &self.projs[p].items {
            self.items[i].protected = on;
            if on {
                self.sel[i] = false;
            }
        }
        if on {
            self.flash(
                format!("🔒 {label} is protected — rscan clean will never touch it"),
                false,
            );
        } else {
            self.flash(format!("{label} is no longer protected"), false);
        }
    }

    fn toggle_cat(&mut self, c: usize) {
        self.show[c] = !self.show[c];
        if !self.show[c] {
            for i in 0..self.items.len() {
                if cat_ix(self.items[i].category) == c {
                    self.sel[i] = false;
                }
            }
        }
        self.rebuild_view(None);
    }

    fn request_clean(&mut self) {
        if self.selected().is_empty() {
            self.flash(
                "Nothing selected yet — press Space (or click a checkbox) to pick projects",
                true,
            );
        } else {
            self.confirm = true;
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        match self.focus {
            Focus::Projects => {
                let n = self.view.len() as isize;
                if n > 0 {
                    self.cursor = (self.cursor as isize + delta).clamp(0, n - 1) as usize;
                    self.fcursor = 0;
                }
            }
            Focus::Folders => {
                let n = self.current().map_or(0, |p| self.visible(p).len()) as isize;
                if n > 0 {
                    self.fcursor = (self.fcursor as isize + delta).clamp(0, n - 1) as usize;
                }
            }
        }
    }

    fn act(&mut self, c: Click) {
        match c {
            Click::Select => match (self.focus, self.current()) {
                (Focus::Projects, Some(p)) => self.toggle_project(p),
                (Focus::Folders, Some(p)) => self.toggle_folder(p, self.fcursor),
                _ => {}
            },
            Click::All => self.toggle_all(),
            Click::Sort => {
                self.sort = self.sort.next();
                self.rebuild_view(None);
            }
            Click::Reverse => {
                self.reverse = !self.reverse;
                self.rebuild_view(None);
            }
            Click::Focus => {
                self.focus = if self.focus == Focus::Projects {
                    Focus::Folders
                } else {
                    Focus::Projects
                };
            }
            Click::Protect => self.toggle_protect(),
            Click::Mode => {
                self.trash = !self.trash;
                self.flash(
                    if self.trash {
                        "Mode: move to Recycle Bin / Trash (recoverable, slower)"
                    } else {
                        "Mode: delete permanently (fast; folders are rebuildable)"
                    },
                    false,
                );
            }
            Click::Cat(c) => self.toggle_cat(c),
            Click::Clean => self.request_clean(),
            Click::Quit => self.done = Some(Outcome::Cancel),
            Click::Yes => {
                let items: Vec<Item> = self
                    .selected()
                    .into_iter()
                    .map(|i| self.items[i].clone())
                    .collect();
                self.done = Some(Outcome::Clean {
                    items,
                    trash: self.trash,
                });
            }
            Click::No => self.confirm = false,
        }
    }

    fn key(&mut self, k: KeyEvent) {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.done = Some(Outcome::Cancel);
            return;
        }
        if self.confirm {
            match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.act(Click::Yes),
                KeyCode::Char('n')
                | KeyCode::Char('N')
                | KeyCode::Esc
                | KeyCode::Enter
                | KeyCode::Char('q') => self.act(Click::No),
                _ => {}
            }
            return;
        }
        self.flash = None;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-10),
            KeyCode::PageDown => self.move_cursor(10),
            KeyCode::Home => self.move_cursor(isize::MIN / 2),
            KeyCode::End => self.move_cursor(isize::MAX / 2),
            KeyCode::Char(' ') => self.act(Click::Select),
            KeyCode::Char('a') => self.act(Click::All),
            KeyCode::Char('s') => self.act(Click::Sort),
            KeyCode::Char('r') => self.act(Click::Reverse),
            KeyCode::Tab | KeyCode::BackTab => self.act(Click::Focus),
            KeyCode::Right | KeyCode::Char('l') => self.focus = Focus::Folders,
            KeyCode::Left | KeyCode::Char('h') => self.focus = Focus::Projects,
            KeyCode::Char('p') => self.act(Click::Protect),
            KeyCode::Char('t') => self.act(Click::Mode),
            KeyCode::Char('d') => self.act(Click::Cat(0)),
            KeyCode::Char('b') => self.act(Click::Cat(1)),
            KeyCode::Char('c') => self.act(Click::Cat(2)),
            KeyCode::Enter => self.act(Click::Clean),
            KeyCode::Char('q') | KeyCode::Esc => self.act(Click::Quit),
            _ => {}
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        let inside = |r: Rect| {
            m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height
        };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(_, c)) = self.hits.iter().find(|(r, _)| inside(*r)) {
                    if !self.confirm || matches!(c, Click::Yes | Click::No) {
                        self.flash = None;
                        self.act(c);
                    }
                    return;
                }
                if self.confirm {
                    return;
                }
                self.flash = None;
                if inside(self.prow_area) {
                    let idx = self.ptable.offset() + (m.row - self.prow_area.y) as usize;
                    if idx < self.view.len() {
                        self.focus = Focus::Projects;
                        let on_box = m.column < self.prow_area.x + 5;
                        if on_box || self.cursor == idx {
                            self.cursor = idx;
                            self.act(Click::Select);
                        } else {
                            self.cursor = idx;
                            self.fcursor = 0;
                        }
                    }
                } else if inside(self.frow_area) {
                    let idx = self.ftable.offset() + (m.row - self.frow_area.y) as usize;
                    if let Some(p) = self.current()
                        && idx < self.visible(p).len()
                    {
                        self.focus = Focus::Folders;
                        self.fcursor = idx;
                        self.act(Click::Select);
                    }
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                if self.confirm {
                    return;
                }
                let d = if m.kind == MouseEventKind::ScrollDown {
                    1
                } else {
                    -1
                };
                let prev = self.focus;
                if inside(self.frow_area) {
                    self.focus = Focus::Folders;
                } else if inside(self.prow_area) {
                    self.focus = Focus::Projects;
                }
                self.move_cursor(d);
                self.focus = prev;
            }
            _ => {}
        }
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> Result<Outcome> {
        loop {
            terminal.draw(|f| self.render(f))?;
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => self.key(k),
                Event::Mouse(m) => self.mouse(m),
                _ => {}
            }
            if let Some(o) = self.done.take() {
                return Ok(o);
            }
        }
    }

    // ── view ────────────────────────────────────────────────────────────

    fn render(&mut self, f: &mut Frame) {
        self.hits.clear();
        let area = f.area();
        // Buttons wrap to a second row on narrow terminals so none get cut off.
        let key_rows = if area.width >= 125 { 1 } else { 2 };
        let [head, body, status, keys] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(key_rows),
        ])
        .areas(area);

        // header
        let head_lines = vec![
            Line::from(vec![
                Span::styled(
                    " rscan clean ",
                    Style::new()
                        .fg(Color::Black)
                        .bg(ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  Pick what to clean. "),
                Span::styled(
                    "Only rebuildable folders are removed — source code, .git and your files are never touched.",
                    DIM,
                ),
            ]),
            match &self.flash {
                Some((m, warn)) => Line::from(Span::styled(
                    format!(" {m}"),
                    Style::new().fg(if *warn { Color::Yellow } else { Color::Green }),
                )),
                None => Line::from(Span::styled(
                    format!(" {}", self.notes.first().cloned().unwrap_or_default()),
                    DIM,
                )),
            },
        ];
        f.render_widget(Paragraph::new(head_lines), head);

        let wide = body.width >= 110;
        let [left, right] = Layout::default()
            .direction(if wide {
                Direction::Horizontal
            } else {
                Direction::Vertical
            })
            .constraints(if wide {
                [Constraint::Percentage(57), Constraint::Percentage(43)]
            } else {
                [Constraint::Percentage(55), Constraint::Percentage(45)]
            })
            .areas(body);
        self.render_projects(f, left);
        self.render_folders(f, right);
        self.render_status(f, status);
        self.render_keys(f, keys);
        if self.confirm {
            self.render_confirm(f, area);
        }
    }

    fn pane(title: String, focused: bool) -> Block<'static> {
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if focused {
                Style::new().fg(ACCENT)
            } else {
                DIM
            })
            .title(Span::styled(
                title,
                Style::new().add_modifier(Modifier::BOLD),
            ))
    }

    fn render_projects(&mut self, f: &mut Frame, area: Rect) {
        let now = ui::now_secs();
        let title = format!(
            " Projects · {} with rebuildable folders · sorted by {}{} ",
            self.view.len(),
            self.sort.label(),
            if self.reverse { " (reversed)" } else { "" }
        );
        let block = Self::pane(title, self.focus == Focus::Projects);
        let inner = block.inner(area);
        f.render_widget(block, area);

        let rows: Vec<Row> = self
            .view
            .iter()
            .map(|&p| {
                let pr = &self.projs[p];
                let (all, any) = self.proj_state(p);
                let check = if pr.protected {
                    Span::styled(" 🔒", Style::new().fg(Color::Yellow))
                } else if all {
                    Span::styled("[x]", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
                } else if any {
                    Span::styled("[~]", Style::new().fg(ACCENT))
                } else {
                    Span::styled("[ ]", DIM)
                };
                let active = pr.newest > 0 && now.saturating_sub(pr.newest) < ACTIVE_SECS;
                let when = if active {
                    Span::styled(
                        format!("● {}", ui::ago(pr.newest)),
                        Style::new().fg(Color::Yellow),
                    )
                } else {
                    Span::raw(ui::ago(pr.newest))
                };
                let name_style = if pr.protected {
                    DIM
                } else {
                    Style::new().add_modifier(Modifier::BOLD)
                };
                let n = self.visible(p).len();
                Row::new(vec![
                    Line::from(check),
                    Line::from(Span::styled(pr.label.clone(), name_style)),
                    Line::from(Span::styled(pr.kinds.clone(), Style::new().fg(ACCENT))),
                    Line::from(ui::bytes(self.proj_bytes(p))).right_aligned(),
                    Line::from(when),
                    Line::from(Span::styled(
                        format!("{n} folder{}", if n == 1 { "" } else { "s" }),
                        DIM,
                    )),
                ])
            })
            .collect();
        let header =
            Row::new(["", "PROJECT", "TYPE", "REBUILDABLE", "LAST CHANGE", "WHAT"]).style(DIM);
        let table = Table::new(
            rows,
            [
                Constraint::Length(3),
                Constraint::Fill(1),
                Constraint::Length(11),
                Constraint::Length(11),
                Constraint::Length(15),
                Constraint::Length(10),
            ],
        )
        .header(header)
        .column_spacing(1)
        .row_highlight_style(if self.focus == Focus::Projects {
            Style::new().bg(Color::Rgb(40, 50, 60))
        } else {
            Style::new().bg(Color::Rgb(30, 32, 36))
        });
        self.ptable.select(if self.view.is_empty() {
            None
        } else {
            Some(self.cursor)
        });
        f.render_stateful_widget(table, inner, &mut self.ptable);
        self.prow_area = Rect {
            y: inner.y + 1,
            height: inner.height.saturating_sub(1),
            ..inner
        };
        if self.view.is_empty() {
            f.render_widget(
                Paragraph::new(Span::styled(
                    "  Nothing to show — all categories hidden? (d / b / c)",
                    DIM,
                )),
                self.prow_area,
            );
        }
    }

    fn render_folders(&mut self, f: &mut Frame, area: Rect) {
        let Some(p) = self.current() else {
            f.render_widget(Self::pane(" Details ".into(), false), area);
            self.frow_area = Rect::default();
            return;
        };
        let pr = &self.projs[p];
        let block = Self::pane(
            format!(" {} — what gets removed ", pr.label),
            self.focus == Focus::Folders,
        );
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [path_area, table_area, note_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(4),
        ])
        .areas(inner);
        f.render_widget(
            Paragraph::new(Span::styled(format!(" {}", ui::short_path(&pr.path)), DIM)),
            path_area,
        );

        let vis = self.visible(p);
        let rows: Vec<Row> = vis
            .iter()
            .map(|&i| {
                let it = &self.items[i];
                let check = if pr.protected {
                    Span::styled(" 🔒", Style::new().fg(Color::Yellow))
                } else if self.sel[i] {
                    Span::styled("[x]", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
                } else {
                    Span::styled("[ ]", DIM)
                };
                Row::new(vec![
                    Line::from(check),
                    Line::from(ui::bytes(it.bytes)).right_aligned(),
                    Line::from(Span::styled(
                        it.category.label(),
                        Style::new().fg(cat_color(it.category)),
                    )),
                    Line::from(Span::raw(it.folder())),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(3),
                Constraint::Length(9),
                Constraint::Length(5),
                Constraint::Fill(1),
            ],
        )
        .header(Row::new(["", "SIZE", "KIND", "FOLDER"]).style(DIM))
        .column_spacing(1)
        .row_highlight_style(if self.focus == Focus::Folders {
            Style::new().bg(Color::Rgb(40, 50, 60))
        } else {
            Style::new()
        });
        self.ftable.select(if vis.is_empty() {
            None
        } else {
            Some(self.fcursor.min(vis.len() - 1))
        });
        f.render_stateful_widget(table, table_area, &mut self.ftable);
        self.frow_area = Rect {
            y: table_area.y + 1,
            height: table_area.height.saturating_sub(1),
            ..table_area
        };

        // What happens / what stays
        let focused_item = vis
            .get(self.fcursor.min(vis.len().saturating_sub(1)))
            .map(|&i| &self.items[i]);
        let mut note = Vec::new();
        if pr.protected {
            note.push(Line::from(Span::styled(
                "🔒 Protected: rscan clean never touches this project. Press p to unprotect.",
                Style::new().fg(Color::Yellow),
            )));
        } else if let Some(it) = focused_item {
            note.push(Line::from(vec![
                Span::styled("Rebuild with: ", DIM),
                Span::styled(it.regen, Style::new().fg(ACCENT)),
                Span::styled(format!("  ({} · {} files)", it.eco, ui::num(it.files)), DIM),
            ]));
        }
        note.push(Line::from(vec![
            Span::styled(
                "Kept: ",
                Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "everything else in this project — source, .git, assets, settings.",
                DIM,
            ),
        ]));
        f.render_widget(
            Paragraph::new(note).wrap(Wrap { trim: false }),
            note_area.inner(Margin::new(1, 0)),
        );
    }

    fn render_status(&mut self, f: &mut Frame, area: Rect) {
        let sel = self.selected();
        let bytes: u64 = sel.iter().map(|&i| self.items[i].bytes).sum();
        let mut projects: Vec<&PathBuf> =
            sel.iter().map(|&i| &self.items[i].project_path).collect();
        projects.sort();
        projects.dedup();
        let mut spans = vec![
            Span::raw(" Selected: "),
            Span::styled(
                format!(
                    "{} project{} · {} folder{} · {}",
                    projects.len(),
                    if projects.len() == 1 { "" } else { "s" },
                    sel.len(),
                    if sel.len() == 1 { "" } else { "s" },
                    ui::bytes(bytes)
                ),
                Style::new()
                    .fg(if sel.is_empty() {
                        Color::DarkGray
                    } else {
                        Color::Yellow
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   Mode: ", DIM),
        ];
        let mode_x = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let mode = if self.trash {
            "Recycle Bin / Trash"
        } else {
            "delete permanently"
        };
        spans.push(Span::styled(
            mode,
            Style::new().fg(if self.trash { Color::Green } else { Color::Red }),
        ));
        self.hits
            .push((Rect::new(mode_x, area.y, mode.len() as u16, 1), Click::Mode));
        spans.push(Span::styled("   Show: ", DIM));
        let mut x = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
        for (i, name) in ["deps", "build", "cache"].iter().enumerate() {
            let label = format!("{} {name}  ", if self.show[i] { "☑" } else { "☐" });
            let w = label.chars().count() as u16;
            self.hits.push((Rect::new(x, area.y, w, 1), Click::Cat(i)));
            x += w;
            spans.push(Span::styled(
                label,
                if self.show[i] {
                    Style::new().fg(cat_color(
                        [Category::Deps, Category::Build, Category::Cache][i],
                    ))
                } else {
                    DIM
                },
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_keys(&mut self, f: &mut Frame, area: Rect) {
        let sort_label = format!("Sort: {}", self.sort.label());
        // Most important first, so they are never the ones that wrap away.
        let buttons: [(&str, &str, Click); 9] = [
            ("Space", "Select", Click::Select),
            ("a", "All/None", Click::All),
            ("s", &sort_label, Click::Sort),
            ("Enter", "Clean…", Click::Clean),
            ("q", "Quit", Click::Quit),
            ("Tab", "Folders", Click::Focus),
            ("p", "Protect", Click::Protect),
            ("r", "Reverse", Click::Reverse),
            ("t", "Mode", Click::Mode),
        ];
        let mut lines: Vec<Line> = vec![Line::raw(" ")];
        let mut x = area.x + 1;
        let mut y = area.y;
        for (key, label, click) in buttons {
            let k = format!(" {key} ");
            let l = format!(" {label} ");
            let w = (k.chars().count() + l.chars().count()) as u16;
            if x + w > area.x + area.width {
                if y + 1 >= area.y + area.height {
                    break;
                }
                y += 1;
                x = area.x + 1;
                lines.push(Line::raw(" "));
            }
            let spans = &mut lines.last_mut().unwrap().spans;
            self.hits.push((Rect::new(x, y, w, 1), click));
            spans.push(Span::styled(
                k,
                Style::new().fg(Color::Black).bg(Color::Gray),
            ));
            spans.push(Span::styled(
                l,
                if click == Click::Clean {
                    Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                } else {
                    Style::new()
                },
            ));
            spans.push(Span::raw(" "));
            x += w + 1;
        }
        f.render_widget(Paragraph::new(lines), area);
    }

    fn render_confirm(&mut self, f: &mut Frame, area: Rect) {
        let sel = self.selected();
        let bytes: u64 = sel.iter().map(|&i| self.items[i].bytes).sum();
        let mut by_proj: Vec<(String, u64, u64)> = Vec::new();
        for &i in &sel {
            let it = &self.items[i];
            match by_proj.iter_mut().find(|p| p.0 == it.project) {
                Some(p) => p.1 += it.bytes,
                None => by_proj.push((it.project.clone(), it.bytes, it.project_newest)),
            }
        }
        by_proj.sort_by_key(|p| std::cmp::Reverse(p.1));
        let now = ui::now_secs();
        let active: Vec<&str> = by_proj
            .iter()
            .filter(|p| p.2 > 0 && now.saturating_sub(p.2) < ACTIVE_SECS)
            .map(|p| p.0.as_str())
            .collect();

        let w = 74.min(area.width.saturating_sub(4));
        let h = (12 + by_proj.len().min(5) as u16 + u16::from(!active.is_empty()))
            .min(area.height.saturating_sub(2));
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::new().fg(Color::Yellow))
            .title(Span::styled(
                " Confirm ",
                Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(r);
        f.render_widget(block, r);

        let n = by_proj.len();
        let mut lines = vec![
            Line::from(Span::styled(
                format!("Clean {n} project{}?", if n == 1 { "" } else { "s" }),
                Style::new().add_modifier(Modifier::BOLD),
            )),
            Line::raw(""),
            Line::from(vec![
                Span::raw(format!(
                    "{} rebuildable folder{} · ",
                    sel.len(),
                    if sel.len() == 1 { "" } else { "s" }
                )),
                Span::styled(
                    ui::bytes(bytes),
                    Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
                Span::raw(if self.trash {
                    " → moved to the Recycle Bin / Trash"
                } else {
                    " → deleted permanently"
                }),
            ]),
        ];
        for (name, b, _) in by_proj.iter().take(5) {
            lines.push(Line::from(Span::styled(
                format!("  • {name}  {}", ui::bytes(*b)),
                DIM,
            )));
        }
        if n > 5 {
            lines.push(Line::from(Span::styled(
                format!("  • … and {} more", n - 5),
                DIM,
            )));
        }
        if !active.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("● Changed in the last 3 days: {}", active.join(", ")),
                Style::new().fg(Color::Yellow),
            )));
        }
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            "Only those folders go. Source code, .git and your files stay.",
            Style::new().fg(Color::Green),
        )));
        lines.push(Line::raw(""));
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            inner.inner(Margin::new(1, 0)),
        );

        let yes = "  Y  Yes, clean  ";
        let no = "  N  No, go back  ";
        let by = inner.y + inner.height.saturating_sub(1);
        let total = (yes.len() + no.len() + 4) as u16;
        let bx = inner.x + inner.width.saturating_sub(total) / 2;
        let yes_r = Rect::new(bx, by, yes.len() as u16, 1);
        let no_r = Rect::new(bx + yes.len() as u16 + 4, by, no.len() as u16, 1);
        f.render_widget(
            Paragraph::new(Span::styled(
                yes,
                Style::new()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            yes_r,
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                no,
                Style::new().fg(Color::Black).bg(Color::Gray),
            )),
            no_r,
        );
        self.hits.push((yes_r, Click::Yes));
        self.hits.push((no_r, Click::No));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Category;

    fn item(project: &str, folder: &str, cat: Category, bytes: u64, protected: bool) -> Item {
        Item {
            project: project.into(),
            project_path: PathBuf::from(format!("/p/{project}")),
            path: PathBuf::from(format!("/p/{project}/{folder}")),
            category: cat,
            eco: "Node",
            regen: "npm install",
            bytes,
            files: 1,
            kinds: "Node".into(),
            project_newest: 0,
            protected,
        }
    }

    fn app() -> App {
        App::new(
            vec![
                item("a", "node_modules", Category::Deps, 300, false),
                item("a", "dist", Category::Build, 50, false),
                item("b", "target", Category::Build, 900, false),
                item("locked", "node_modules", Category::Deps, 999, true),
            ],
            [true; 3],
            false,
            vec![],
        )
    }

    #[test]
    fn nothing_selected_at_start() {
        assert!(app().selected().is_empty());
    }

    #[test]
    fn select_all_skips_protected_and_toggles_back() {
        let mut a = app();
        a.toggle_all();
        let sel = a.selected();
        assert_eq!(sel.len(), 3);
        assert!(sel.iter().all(|&i| !a.items[i].protected));
        a.toggle_all();
        assert!(a.selected().is_empty());
    }

    #[test]
    fn protected_project_cannot_be_selected() {
        let mut a = app();
        let locked = a.projs.iter().position(|p| p.protected).unwrap();
        a.toggle_project(locked);
        assert!(a.selected().is_empty());
    }

    #[test]
    fn hiding_a_category_deselects_it() {
        let mut a = app();
        a.toggle_all();
        a.toggle_cat(0); // hide deps
        assert!(
            a.selected()
                .iter()
                .all(|&i| a.items[i].category != Category::Deps)
        );
    }

    #[test]
    fn sort_cycles() {
        let mut a = app();
        // biggest first, but protected ("locked", 999) always last
        assert_eq!(a.projs[a.view[0]].label, "b");
        assert_eq!(a.projs[*a.view.last().unwrap()].label, "locked");
        a.act(Click::Sort);
        a.act(Click::Sort);
        a.act(Click::Sort); // name
        assert_eq!(a.projs[a.view[0]].label, "a");
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn sample() -> App {
        let mk = |p: &str, f: &str, c: Category, b: u64, newest: u64, prot: bool| Item {
            project: p.into(),
            project_path: PathBuf::from(format!("C:/code/{p}")),
            path: PathBuf::from(format!("C:/code/{p}/{f}")),
            category: c,
            eco: "Node",
            regen: "npm/pnpm/yarn install",
            bytes: b,
            files: 1234,
            kinds: "TypeScript".into(),
            project_newest: newest,
            protected: prot,
        };
        let now = ui::now_secs();
        App::new(
            vec![
                mk(
                    "website",
                    "node_modules",
                    Category::Deps,
                    421 << 20,
                    now - 3600,
                    false,
                ),
                mk(
                    "website",
                    "dist",
                    Category::Build,
                    3 << 20,
                    now - 3600,
                    false,
                ),
                mk(
                    "engine",
                    "build/win-debug",
                    Category::Build,
                    9 << 30,
                    now - 40 * 86400,
                    false,
                ),
                mk(
                    "my-game",
                    ".cache",
                    Category::Cache,
                    13 << 30,
                    now - 15 * 86400,
                    true,
                ),
            ],
            [true; 3],
            false,
            vec!["Nothing is selected. Space selects a project.".into()],
        )
    }

    fn draw(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.render(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_wide_narrow_and_confirm() {
        let mut a = sample();
        let wide = draw(&mut a, 140, 22);
        println!("{wide}\n");
        assert!(wide.contains("Projects · 3"));
        assert!(wide.contains("Selected: 0 projects"));
        let narrow = draw(&mut a, 80, 30);
        println!("{narrow}\n");
        a.toggle_all();
        a.request_clean();
        let modal = draw(&mut a, 140, 26);
        println!("{modal}");
        assert!(modal.contains("Clean 2 projects?"));
        assert!(modal.contains("Changed in the last 3 days: website"));
    }
}
