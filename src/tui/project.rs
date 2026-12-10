//! The project screen: open questions, task tree, delivery markers, decisions, resume command.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::all::{self, ProjectSummary};
use super::glyphs::{self, ago, fit};
use super::{plans, timeline};
use crate::event::Stall;
use crate::ids::TaskId;
use crate::replay::{Board, Plan, Status, Task};
use crate::store::Store;
use crate::{clock, git, project, registry, status};

const POLL: Duration = Duration::from_millis(500);
const DELIVERY_EVERY: Duration = Duration::from_secs(10);
const ALL_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Default)]
pub struct Delivery {
    pub committed: bool,
    pub on_remote: bool,
    pub pr: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    Project,
    Timeline(usize),
    Plans,
    PastPlan(usize),
    All,
}

pub enum Start {
    Project(PathBuf),
    All,
}

pub struct ProjectView<'a> {
    pub name: &'a str,
    pub board: &'a Board,
    pub plan: usize,
    pub delivery: &'a HashMap<TaskId, Delivery>,
    pub git_repo: bool,
    pub now: jiff::Timestamp,
    pub scroll: u16,
    pub home: Option<PathBuf>,
}

/// Delivery markers per visible task. A false answer from git is not remembered across
/// calls that clear it; the caller decides when to `retain` only the true entries.
pub fn delivery_for(
    plan: &Plan,
    dir: &Path,
    cache: &mut HashMap<String, bool>,
) -> HashMap<TaskId, Delivery> {
    let mut out = HashMap::new();
    for t in plan.visible_tasks() {
        let on_remote = t.pushed.is_some()
            || t.commits.iter().any(|sha| {
                *cache
                    .entry(sha.clone())
                    .or_insert_with(|| git::remote_contains(dir, sha))
            });
        out.insert(
            t.id,
            Delivery {
                committed: !t.commits.is_empty(),
                on_remote,
                pr: t.pr.clone(),
            },
        );
    }
    out
}

const HEAD: Style = Style::new().add_modifier(Modifier::BOLD);
const DIM: Style = Style::new().fg(Color::DarkGray);

/// `left` padded so `right` sits at the right edge. The left text keeps at least 40% of the
/// width; a longer right text is cut with `…` instead of dropped.
fn row(left: &str, right: &str, width: usize, style: Style) -> Line<'static> {
    let right_max = width.saturating_sub(width * 40 / 100 + 1);
    let right = if right.is_empty() || right_max == 0 {
        String::new()
    } else {
        fit(right, right_max)
    };
    let left = if right.is_empty() {
        fit(left, width)
    } else {
        fit(left, width - right.width() - 1)
    };
    let pad = width.saturating_sub(left.width() + right.width());
    let mut spans = vec![Span::styled(left, style)];
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(right, DIM));
    }
    Line::from(spans)
}

fn task_right(plan: &Plan, t: &Task, v: &ProjectView) -> String {
    let mut parts: Vec<String> = Vec::new();
    if t.status == Status::InProgress
        && let Some(p) = plan.pct(t.id)
    {
        parts.push(format!("{p}%"));
    }
    let d = v.delivery.get(&t.id).cloned().unwrap_or_default();
    if d.committed {
        parts.push("💾".into());
    }
    if d.on_remote {
        parts.push("🌐".into());
    }
    if let Some(pr) = &d.pr {
        parts.push(format!("🔀#{pr}"));
    }
    if t.status == Status::Done && v.git_repo && t.commits.is_empty() && plan.is_leaf(t) {
        parts.push("uncommitted".into());
    }
    if t.status == Status::Stalled {
        match &t.stall {
            Some(Stall::Question(q)) if plan.ready_to_resume(t.id) => {
                parts.push(format!("ready to resume ({q} ✓)"));
            }
            Some(Stall::Question(q)) => parts.push(format!("waiting on {q}")),
            Some(Stall::Text(r)) => parts.push(r.clone()),
            None => {}
        }
    }
    parts.join(" ")
}

/// True when the view shows a plan that is not the board's current one.
fn is_past(v: &ProjectView) -> bool {
    v.plan + 1 < v.board.plans.len()
}

/// True when the all projects screen is due a refresh: at least `ALL_EVERY` since the last.
fn all_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= ALL_EVERY
}

/// True when the log should be re-read: at least `POLL` since the last check.
fn poll_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= POLL
}

/// The OPEN QUESTIONS block, cut to `max_h` lines with a `… N more` row when it does not fit.
fn question_lines(v: &ProjectView, width: usize, max_h: usize) -> Vec<Line<'static>> {
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let open = plan.open_questions();
    if open.is_empty() || max_h < 2 {
        return Vec::new();
    }
    let mut rows: Vec<Line<'static>> = open
        .iter()
        .map(|q| {
            let task = q.task.map(|t| format!("task {t} · ")).unwrap_or_default();
            let right = format!("{task}{}", ago(q.asked, v.now));
            row(
                &format!("  {}  {}", q.q, q.text),
                &right,
                width,
                Style::new(),
            )
        })
        .collect();
    let title = if is_past(v) {
        "❓ QUESTIONS LEFT OPEN WHEN THIS PLAN ENDED"
    } else {
        "❓ OPEN QUESTIONS"
    };
    let mut out = vec![Line::styled(title, HEAD)];
    if rows.len() + 2 > max_h {
        let keep = max_h.saturating_sub(2);
        let more = rows.len() - keep;
        rows.truncate(keep);
        out.extend(rows);
        out.push(Line::styled(format!("  … {more} more"), DIM));
    } else {
        out.extend(rows);
        out.push(Line::raw(""));
    }
    out
}

fn id_width<'a>(ids: impl Iterator<Item = &'a Task>) -> usize {
    ids.map(|t| t.id.to_string().width()).max().unwrap_or(0)
}

/// Tasks, decisions: the part that scrolls.
fn body_lines(v: &ProjectView, width: usize) -> Vec<Line<'static>> {
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    out.push(Line::styled("TASKS", HEAD));
    let tasks = plan.visible_tasks();
    let top_w = id_width(tasks.iter().copied().filter(|t| !t.id.is_sub()));
    let sub_w = id_width(tasks.iter().copied().filter(|t| t.id.is_sub()));
    for t in tasks {
        let (indent, idw) = if t.id.is_sub() {
            ("    ", sub_w)
        } else {
            ("  ", top_w)
        };
        let left = format!(
            "{indent}{} {:<idw$} {}",
            glyphs::status(t.status),
            t.id.to_string(),
            t.title
        );
        let style = match t.status {
            Status::Done | Status::Cancelled => DIM,
            _ => Style::new(),
        };
        out.push(row(&left, &task_right(plan, t, v), width, style));
    }
    if !plan.decisions.is_empty() {
        out.push(Line::raw(""));
        out.push(Line::styled("DECISIONS", HEAD));
        let skip = plan.decisions.len().saturating_sub(3);
        for d in &plan.decisions[skip..] {
            out.push(row(
                &format!("  {}  {}", d.d, d.text),
                "",
                width,
                Style::new(),
            ));
        }
    }
    out
}

fn resume_line(v: &ProjectView, width: usize) -> Option<Line<'static>> {
    let s = v.board.plans.get(v.plan)?.sessions.last()?;
    let cmd = status::resume_command(s, v.home.as_deref());
    Some(Line::styled(fit(&format!("▶ resume: {cmd}"), width), HEAD))
}

fn max_body_scroll(lines: usize, height: u16) -> u16 {
    lines.saturating_sub(height as usize).min(u16::MAX as usize) as u16
}

fn question_height(v: &ProjectView, width: usize, area_h: u16) -> u16 {
    question_lines(v, width, area_h as usize / 2).len() as u16
}

/// How far the body can scroll in `area`.
pub fn max_scroll(v: &ProjectView, area: Rect) -> u16 {
    let q = question_height(v, area.width as usize, area.height);
    let extra = 2 + q + u16::from(resume_line(v, 1).is_some());
    let h = area.height.saturating_sub(extra);
    max_body_scroll(body_lines(v, area.width as usize).len(), h)
}

pub fn render_project(f: &mut Frame, area: Rect, v: &ProjectView) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let resume = resume_line(v, w);
    let questions = question_lines(v, w, area.height as usize / 2);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(questions.len() as u16),
        Constraint::Min(0),
        Constraint::Length(u16::from(resume.is_some())),
        Constraint::Length(1),
    ])
    .split(area);

    let (done, total) = v
        .board
        .plans
        .get(v.plan)
        .map(Plan::counts)
        .unwrap_or_default();
    let title = if is_past(v) {
        format!("estado · {} · plan {} (read-only)", v.name, v.plan + 1)
    } else {
        format!("estado · {}", v.name)
    };
    let right = format!("{} {done}/{total}", glyphs::bar(done, total, 10));
    f.render_widget(Paragraph::new(row(&title, &right, w, HEAD)), rows[0]);

    f.render_widget(Paragraph::new(questions), rows[1]);

    let lines = body_lines(v, w);
    let scroll = v.scroll.min(max_body_scroll(lines.len(), rows[2].height));
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), rows[2]);

    if let Some(r) = resume {
        f.render_widget(Paragraph::new(r), rows[3]);
    }
    let footer = if is_past(v) {
        fit("[Esc] back  [t] timeline  [q] quit", w)
    } else {
        fit(
            "[t] timeline  [p] past plans  [a] all projects  [q] quit",
            w,
        )
    };
    f.render_widget(Paragraph::new(Line::styled(footer, DIM)), rows[4]);
}

fn log_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

struct App {
    root: Option<PathBuf>,
    name: String,
    store: Option<Store>,
    board: Board,
    delivery: HashMap<TaskId, Delivery>,
    cache: HashMap<String, bool>,
    git_repo: bool,
    scroll: u16,
    stamp: Option<(u64, std::time::SystemTime)>,
    last_delivery: Instant,
    last_poll: Instant,
    screen: Screen,
    selected: usize,
    home: Option<PathBuf>,
    rows: Vec<ProjectSummary>,
    last_all: Instant,
    /// The open project came from the all projects screen, so Esc goes back there.
    from_all: bool,
    /// One-line message shown in place of the footer on the All screen.
    notice: Option<String>,
}

impl App {
    fn new(start: Start) -> std::io::Result<App> {
        App::new_with(start, registry::home())
    }

    fn new_with(start: Start, home: Option<PathBuf>) -> std::io::Result<App> {
        let mut app = App {
            root: None,
            name: String::new(),
            store: None,
            board: Board::new(),
            delivery: HashMap::new(),
            cache: HashMap::new(),
            git_repo: false,
            scroll: 0,
            stamp: None,
            last_delivery: Instant::now(),
            last_poll: Instant::now(),
            screen: Screen::Project,
            selected: 0,
            home,
            rows: Vec::new(),
            last_all: Instant::now(),
            from_all: false,
            notice: None,
        };
        match start {
            Start::Project(root) => app.load_project(root)?,
            Start::All => app.enter_all(),
        }
        Ok(app)
    }

    fn load_project(&mut self, root: PathBuf) -> std::io::Result<()> {
        let store = Store::new(root.clone());
        let board = store
            .board()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.name = project::name(&root);
        self.git_repo = git::is_repo(&root);
        self.board = board;
        self.stamp = log_stamp(&store.log_path());
        self.delivery.clear();
        self.cache.clear();
        self.root = Some(root);
        self.store = Some(store);
        self.refresh_delivery();
        self.go(Screen::Project);
        Ok(())
    }

    /// Fresh entry or return from a project: the cursor lands on the open project's row,
    /// else on row 0.
    fn enter_all(&mut self) {
        self.selected = 0;
        self.refresh_rows(self.root.clone());
        self.go(Screen::All);
    }

    /// Re-summarize every registered project, keeping the selection on the same project.
    fn refresh_rows(&mut self, keep: Option<PathBuf>) {
        let mut rows: Vec<ProjectSummary> = self
            .home
            .as_deref()
            .map(registry::list)
            .unwrap_or_default()
            .iter()
            .map(|r| all::summarize(r))
            .collect();
        all::sort(&mut rows);
        if let Some(i) = keep.and_then(|k| rows.iter().position(|r| r.root == k)) {
            self.selected = i;
        }
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        self.rows = rows;
        self.last_all = Instant::now();
    }

    fn key_all(&mut self, k: KeyEvent) -> bool {
        self.notice = None;
        match k.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Char('j') | KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
            }
            KeyCode::Char('k') | KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(r) = self.rows.get(self.selected).filter(|r| !r.missing) {
                    let (root, name) = (r.root.clone(), r.name.clone());
                    match self.load_project(root) {
                        Ok(()) => self.from_all = true,
                        Err(e) => self.notice = Some(format!("cannot open {name}: {e}")),
                    }
                }
            }
            KeyCode::Char('f') => {
                if let (Some(r), Some(home)) = (self.rows.get(self.selected), &self.home)
                    && r.missing
                {
                    let _ = registry::forget(home, &r.root);
                    let keep = self.rows.get(self.selected + 1).map(|r| r.root.clone());
                    self.refresh_rows(keep);
                }
            }
            _ => {}
        }
        false
    }

    fn refresh_delivery(&mut self) {
        let Some(root) = &self.root else { return };
        if self.git_repo {
            // Only positive answers are final; a push may land at any time.
            self.cache.retain(|_, on_remote| *on_remote);
        }
        let plan = self.board.current();
        self.delivery = delivery_for(plan, root, &mut self.cache);
        self.last_delivery = Instant::now();
    }

    /// Reload when the log's (len, mtime) changed. True when the screen needs a redraw.
    fn poll_log(&mut self) -> bool {
        if self.screen == Screen::All {
            if all_due(self.last_all, Instant::now()) {
                let keep = self.rows.get(self.selected).map(|r| r.root.clone());
                self.refresh_rows(keep);
                return true;
            }
            return false;
        }
        let Some(store) = &self.store else {
            return false;
        };
        let stamp = log_stamp(&store.log_path());
        let changed = stamp != self.stamp;
        if changed {
            self.stamp = stamp;
            if let Ok(b) = store.board() {
                self.board = b;
            }
        }
        if changed || self.last_delivery.elapsed() >= DELIVERY_EVERY {
            self.refresh_delivery();
            return true;
        }
        false
    }

    fn view(&self, plan: usize) -> ProjectView<'_> {
        let current = plan + 1 == self.board.plans.len();
        ProjectView {
            name: &self.name,
            board: &self.board,
            plan,
            delivery: &self.delivery,
            // Delivery markers are only tracked for the current plan.
            git_repo: self.git_repo && current,
            now: clock::now().timestamp(),
            scroll: self.scroll,
            home: registry::home(),
        }
    }

    fn last_plan(&self) -> usize {
        self.board.plans.len().saturating_sub(1)
    }

    fn draw(&self, f: &mut Frame) {
        let area = f.area();
        match self.screen {
            Screen::All => all::render_all_with(
                f,
                area,
                &self.rows,
                self.selected,
                clock::now().timestamp(),
                self.notice.as_deref(),
            ),
            Screen::Project => render_project(f, area, &self.view(self.last_plan())),
            Screen::PastPlan(i) => render_project(f, area, &self.view(i)),
            Screen::Timeline(i) => {
                if let Some(p) = self.board.plans.get(i) {
                    timeline::render_timeline(f, area, p, self.scroll);
                }
            }
            Screen::Plans => plans::render_plans(f, area, &self.board, self.selected),
        }
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.scroll = 0;
    }

    /// Returns true to quit.
    fn key(&mut self, k: KeyEvent, area: Rect) -> bool {
        if k.kind != KeyEventKind::Press {
            return false;
        }
        if self.screen == Screen::All {
            return self.key_all(k);
        }
        let max = match self.screen {
            Screen::Project => max_scroll(&self.view(self.last_plan()), area),
            Screen::PastPlan(i) => max_scroll(&self.view(i), area),
            Screen::Timeline(i) => self
                .board
                .plans
                .get(i)
                .map_or(0, |p| timeline::max_scroll(p, area)),
            Screen::Plans | Screen::All => 0,
        };
        let down = matches!(k.code, KeyCode::Char('j') | KeyCode::Down);
        let up = matches!(k.code, KeyCode::Char('k') | KeyCode::Up);
        match k.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Esc => match self.screen {
                Screen::Project if self.from_all => self.enter_all(),
                Screen::Project | Screen::All => {}
                Screen::PastPlan(_) => self.go(Screen::Plans),
                Screen::Timeline(i) if i < self.last_plan() => self.go(Screen::PastPlan(i)),
                _ => self.go(Screen::Project),
            },
            _ if self.screen == Screen::Plans && (down || up) => {
                let last = self.last_plan();
                self.selected = if down {
                    (self.selected + 1).min(last)
                } else {
                    self.selected.saturating_sub(1)
                };
            }
            KeyCode::Enter if self.screen == Screen::Plans => {
                let i = self.selected.min(self.last_plan());
                // The current plan opens as the live project screen.
                if i < self.last_plan() {
                    self.go(Screen::PastPlan(i));
                } else {
                    self.go(Screen::Project);
                }
            }
            _ if down => self.scroll = (self.scroll + 1).min(max),
            _ if up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Char('t') => {
                let i = match self.screen {
                    Screen::PastPlan(i) => i,
                    _ => self.last_plan(),
                };
                self.go(Screen::Timeline(i));
            }
            KeyCode::Char('p') => {
                self.selected = self.last_plan();
                self.go(Screen::Plans);
            }
            KeyCode::Char('a') => self.enter_all(),
            _ => {}
        }
        false
    }
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|f| app.draw(f))?;
            dirty = false;
        }
        if event::poll(POLL)? {
            match event::read()? {
                Event::Key(k) => {
                    let size = terminal.size()?;
                    if app.key(k, Rect::new(0, 0, size.width, size.height)) {
                        return Ok(());
                    }
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
        // Held keys and resize streams must not starve the log refresh.
        if poll_due(app.last_poll, Instant::now()) {
            app.last_poll = Instant::now();
            if app.poll_log() {
                dirty = true;
            }
        }
    }
}

/// Open the viewer. The terminal is restored on every exit path, panics included.
pub fn run(start: Start) -> std::io::Result<()> {
    let mut app = App::new(start)?;
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use unicode_width::UnicodeWidthStr;

    const LOG: &str = include_str!("../../tests/fixtures/viewer.log");

    pub(crate) fn lines(buf: &Buffer) -> Vec<String> {
        let a = buf.area;
        (0..a.height)
            .map(|y| {
                let mut s = String::new();
                let mut skip = 0;
                for x in 0..a.width {
                    let sym = buf[(x, y)].symbol();
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    skip = sym.width().saturating_sub(1);
                    s.push_str(sym);
                }
                s.trim_end().to_string()
            })
            .collect()
    }

    fn draw(log: &str, w: u16, h: u16, git_repo: bool) -> Vec<String> {
        draw_scroll(log, w, h, git_repo, 0)
    }

    fn draw_scroll(log: &str, w: u16, h: u16, git_repo: bool, scroll: u16) -> Vec<String> {
        let board = replay(&parse_all(log));
        let mut cache = HashMap::new();
        let dir = std::env::temp_dir();
        let delivery = delivery_for(board.current(), &dir, &mut cache);
        let v = ProjectView {
            name: "voxel",
            board: &board,
            plan: board.plans.len() - 1,
            delivery: &delivery,
            git_repo,
            now: "2026-12-10T15:12:03Z".parse().unwrap(),
            scroll,
            home: None,
        };
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| render_project(f, f.area(), &v)).unwrap();
        lines(t.backend().buffer())
    }

    fn find<'a>(l: &'a [String], needle: &str) -> &'a String {
        l.iter()
            .find(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in {l:#?}"))
    }

    #[test]
    fn project_screen_shows_questions_first_and_tree() {
        let l = draw(LOG, 80, 24, true);
        let pos = |n: &str| l.iter().position(|s| s.contains(n)).unwrap();
        assert!(pos("OPEN QUESTIONS") < pos("TASKS"), "{l:#?}");
        let q = find(&l, "Q5");
        assert!(q.contains("Keep old saves?"), "{q}");
        assert!(find(&l, "9.2").contains("ready to resume"));
        let t8 = find(&l, " 8 ");
        assert!(
            t8.contains("💾") && t8.contains("🌐") && t8.contains("🔀#41"),
            "{t8}"
        );
        let t91 = find(&l, "9.1");
        assert!(t91.contains("💾") && !t91.contains("🌐"), "{t91}");
        assert!(l[0].contains("estado · voxel"), "{}", l[0]);
        assert!(l.last().unwrap().contains("[t] timeline"));
        assert!(find(&l, "▶ resume:").contains("claude --resume"));
    }

    #[test]
    fn uncommitted_marker_only_in_git_repo() {
        let log = "# estado log v1\n2026-12-10T15:00:00+00:00 NEW_TASK 1 \"A\"\n2026-12-10T15:01:00+00:00 TASK_DONE 1 \"x\"\n";
        let l = draw(log, 80, 24, true);
        assert!(find(&l, " 1 ").contains("uncommitted"), "{l:#?}");
        let l = draw(log, 80, 24, false);
        assert!(!l.iter().any(|s| s.contains("uncommitted")), "{l:#?}");
    }

    #[test]
    fn narrow_terminal_does_not_panic() {
        draw(LOG, 30, 8, true);
        draw(LOG, 1, 1, true);
        let long = "x".repeat(200);
        let log = format!(
            "# estado log v1\n2026-12-10T15:00:00+00:00 NEW_TASK 1 \"{long}\"\n2026-12-10T15:01:00+00:00 OPEN_QUESTION Q1 1 \"{long}\"\n"
        );
        let l = draw(&log, 40, 12, true);
        assert!(l.iter().all(|s| s.width() <= 40), "{l:#?}");
        assert!(find(&l, "⬜ 1").ends_with('…'), "{l:#?}");
    }

    fn many_tasks_log(n: usize) -> String {
        let mut log = String::from("# estado log v1\n");
        for i in 1..=n {
            log.push_str(&format!(
                "2026-12-10T15:00:{i:02}+00:00 NEW_TASK {i} \"task number {i}\"\n"
            ));
        }
        log.push_str("2026-12-10T15:10:00+00:00 OPEN_QUESTION Q1 1 \"Pinned question?\"\n");
        log
    }

    #[test]
    fn open_questions_stay_pinned_when_scrolling() {
        let log = many_tasks_log(30);
        let l = draw_scroll(&log, 60, 14, true, 0);
        assert!(l.iter().any(|s| s.contains("Pinned question?")), "{l:#?}");
        let board = replay(&parse_all(&log));
        let delivery = HashMap::new();
        let v = ProjectView {
            name: "x",
            board: &board,
            plan: 0,
            delivery: &delivery,
            git_repo: true,
            now: "2026-12-10T15:12:03Z".parse().unwrap(),
            scroll: 0,
            home: None,
        };
        let max = max_scroll(&v, Rect::new(0, 0, 60, 14));
        assert!(max > 0);
        let l = draw_scroll(&log, 60, 14, true, max);
        assert!(l.iter().any(|s| s.contains("OPEN QUESTIONS")), "{l:#?}");
        assert!(l.iter().any(|s| s.contains("Pinned question?")), "{l:#?}");
        assert!(l.iter().any(|s| s.contains("task number 30")), "{l:#?}");
        assert!(!l.iter().any(|s| s.contains("task number 1 ")), "{l:#?}");
    }

    #[test]
    fn many_open_questions_are_capped_with_more_row() {
        let mut log = String::from("# estado log v1\n2026-12-10T15:00:00+00:00 NEW_TASK 1 \"A\"\n");
        for q in 1..=10 {
            log.push_str(&format!(
                "2026-12-10T15:01:{q:02}+00:00 OPEN_QUESTION Q{q} 1 \"question {q}\"\n"
            ));
        }
        let l = draw(&log, 60, 12, false);
        assert!(l.iter().any(|s| s.contains("… 6 more")), "{l:#?}");
        assert!(l.iter().any(|s| s.contains("TASKS")), "{l:#?}");
    }

    #[test]
    fn long_stall_reason_is_truncated_not_dropped() {
        let reason = "waiting for the upstream maintainers to release a fixed version";
        let log = format!(
            "# estado log v1\n2026-12-10T15:00:00+00:00 NEW_TASK 1 \"A rather long task title here\"\n2026-12-10T15:01:00+00:00 TASK_STALLED 1 \"{reason}\"\n"
        );
        let l = draw(&log, 50, 10, false);
        let r = find(&l, "A rather");
        assert!(r.width() <= 50, "{r}");
        assert!(r.contains("waiting") && r.ends_with('…'), "{r}");
    }

    #[test]
    fn ids_are_padded_so_titles_align() {
        let mut log = String::from("# estado log v1\n");
        for i in 1..=10 {
            log.push_str(&format!(
                "2026-12-10T15:00:{i:02}+00:00 NEW_TASK {i} \"title{i}\"\n"
            ));
        }
        let l = draw(&log, 60, 20, false);
        let col = |needle: &str| {
            let s = find(&l, needle);
            s[..s.find(needle).unwrap()].width()
        };
        assert_eq!(col("title9"), col("title10"), "{l:#?}");
    }

    const TWO_PLANS: &str = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"oldtask\"\n\
2026-12-10T15:00:30+00:00 OPEN_QUESTION Q1 1 \"Left open?\"\n\
2026-12-10T15:01:00+00:00 CLEAN_TASKS \"fresh\"\n\
2026-12-10T15:03:00+00:00 NEW_TASK 2 \"newtask\"\n";

    fn app_with(log: &str) -> (tempfile::TempDir, App) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join(".estado");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("log"), log).unwrap();
        let app = App::new(Start::Project(d.path().to_path_buf())).unwrap();
        (d, app)
    }

    fn press(app: &mut App, c: KeyCode) -> bool {
        app.key(
            KeyEvent::new(c, KeyModifiers::NONE),
            Rect::new(0, 0, 80, 20),
        )
    }

    fn screen_lines(app: &App) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(80, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        lines(t.backend().buffer())
    }

    #[test]
    fn key_flow_between_screens() {
        let (_d, mut app) = app_with(TWO_PLANS);
        assert_eq!(app.screen, Screen::Project);
        assert!(!press(&mut app, KeyCode::Char('p')));
        assert_eq!((app.screen, app.selected), (Screen::Plans, 1));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected, 1, "clamped at the last plan");
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.selected, 0);
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.selected, 0, "clamped at the first plan");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::PastPlan(0));
        let l = screen_lines(&app);
        assert!(l.iter().any(|s| s.contains("oldtask")), "{l:#?}");
        assert!(!l.iter().any(|s| s.contains("newtask")), "{l:#?}");
        assert!(!press(&mut app, KeyCode::Esc));
        assert_eq!(app.screen, Screen::Plans);
        assert!(!press(&mut app, KeyCode::Esc));
        assert_eq!(app.screen, Screen::Project);
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.screen, Screen::Timeline(1));
        let l = screen_lines(&app);
        assert!(l.iter().any(|s| s.contains("plan 2 timeline")), "{l:#?}");
        assert!(!press(&mut app, KeyCode::Esc));
        assert_eq!(app.screen, Screen::Project);
        assert!(
            !press(&mut app, KeyCode::Esc),
            "Esc on the top screen does nothing"
        );
        assert_eq!(app.screen, Screen::Project);
        assert!(press(&mut app, KeyCode::Char('q')), "only q quits");
    }

    #[test]
    fn timeline_from_past_plan_shows_that_plan() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.screen, Screen::Timeline(0));
        let l = screen_lines(&app);
        assert!(l.iter().any(|s| s.contains("plan 1 timeline")), "{l:#?}");
        assert!(l.iter().any(|s| s.contains("oldtask")), "{l:#?}");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::PastPlan(0));
    }

    #[test]
    fn enter_on_current_plan_opens_live_project() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Project);
    }

    #[test]
    fn past_plan_is_labeled_read_only() {
        let (_d, mut app) = app_with(TWO_PLANS);
        let live = screen_lines(&app);
        assert!(!live[0].contains("read-only"), "{live:#?}");
        assert!(live.last().unwrap().contains("[p] past plans"));
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        let l = screen_lines(&app);
        assert!(
            l[0].contains("estado · ") && l[0].contains("plan 1 (read-only)"),
            "{l:#?}"
        );
        assert!(
            l.iter()
                .any(|s| s.contains("QUESTIONS LEFT OPEN WHEN THIS PLAN ENDED")),
            "{l:#?}"
        );
        assert!(!l.iter().any(|s| s.contains("❓ OPEN QUESTIONS")), "{l:#?}");
        let f = l.last().unwrap();
        assert!(
            f.contains("[Esc] back  [t] timeline  [q] quit") && !f.contains("[a]"),
            "{f}"
        );
    }

    fn all_app() -> (tempfile::TempDir, tempfile::TempDir, App, Vec<PathBuf>) {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let roots = super::super::all::tests::fixtures(work.path());
        for r in &roots {
            registry::add(home.path(), r).unwrap();
        }
        let app = App::new_with(Start::All, Some(home.path().to_path_buf())).unwrap();
        (home, work, app, roots)
    }

    #[test]
    fn forget_removes_missing_project() {
        let (home, _w, mut app, roots) = all_app();
        assert_eq!(app.screen, Screen::All);
        assert_eq!(app.rows.len(), 4);
        press(&mut app, KeyCode::Char('f'));
        assert_eq!(
            registry::list(home.path()).len(),
            4,
            "f on a live row does nothing"
        );
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        assert!(app.rows[app.selected].missing);
        press(&mut app, KeyCode::Char('f'));
        let left = registry::list(home.path());
        assert_eq!(left.len(), 3);
        assert!(!left.contains(&roots[0]), "D is forgotten");
        assert_eq!(app.rows.len(), 3);
        assert!(app.selected < 3);
    }

    #[test]
    fn all_screen_esc_enter_and_a() {
        let (_h, _w, mut app, _r) = all_app();
        assert!(!press(&mut app, KeyCode::Esc), "Esc on All does nothing");
        assert_eq!(app.screen, Screen::All);
        let l = screen_lines(&app);
        assert!(l[1].contains("❓2") && l[1].contains('A'), "{l:#?}");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Project);
        assert_eq!(app.name, "A");
        assert!(!press(&mut app, KeyCode::Esc));
        assert_eq!(app.screen, Screen::All, "Esc returns to All");
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::All, "a missing project does not open");
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.screen, Screen::All);
        assert!(press(&mut app, KeyCode::Char('q')));
    }

    #[test]
    fn esc_back_to_all_keeps_your_place() {
        let (_h, _w, mut app, _r) = all_app();
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        let name = app.rows[2].name.clone();
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.name, name);
        press(&mut app, KeyCode::Esc);
        assert_eq!((app.screen, app.selected), (Screen::All, 2));
        // [a] from a project starts on that project's row.
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn unreadable_project_shows_notice() {
        let (_h, w, mut app, _r) = all_app();
        // B is row 1; make its log a directory so loading fails after the summary succeeded.
        press(&mut app, KeyCode::Char('j'));
        let log = w.path().join("B/.estado/log");
        std::fs::remove_file(&log).unwrap();
        std::fs::create_dir(&log).unwrap();
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::All);
        let l = screen_lines(&app);
        assert!(l.last().unwrap().contains("cannot open B"), "{l:#?}");
        press(&mut app, KeyCode::Char('j'));
        assert!(app.notice.is_none());
    }

    #[test]
    fn a_from_a_project_opened_directly() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.screen, Screen::All);
    }

    #[test]
    fn all_refresh_is_due_every_two_seconds() {
        let t0 = Instant::now();
        assert!(!all_due(t0, t0 + Duration::from_millis(1999)));
        assert!(all_due(t0, t0 + Duration::from_secs(2)));
    }

    #[test]
    fn poll_due_after_interval() {
        let t0 = Instant::now();
        assert!(!poll_due(t0, t0));
        assert!(!poll_due(t0, t0 + POLL - Duration::from_millis(1)));
        assert!(poll_due(t0, t0 + POLL));
        assert!(!poll_due(t0 + POLL, t0), "clock going backwards is not due");
    }

    #[test]
    fn delivery_detects_manual_push() {
        use std::process::Command;
        let d = tempfile::tempdir().unwrap();
        let base = d.path().canonicalize().unwrap();
        let g = |dir: &Path, args: &[&str]| {
            let o = Command::new("git")
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args([
                    "-c",
                    "init.defaultBranch=main",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(o.status.success(), "{args:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let remote = base.join("remote.git");
        std::fs::create_dir(&remote).unwrap();
        g(&remote, &["init", "--bare"]);
        let work = base.join("work");
        g(&base, &["clone", remote.to_str().unwrap(), "work"]);
        std::fs::write(work.join("a"), "1").unwrap();
        g(&work, &["add", "."]);
        g(&work, &["commit", "-m", "one"]);
        let one = g(&work, &["rev-parse", "--short", "HEAD"]);
        g(&work, &["push", "origin", "HEAD:main"]);
        g(&work, &["fetch", "origin"]);
        std::fs::write(work.join("b"), "2").unwrap();
        g(&work, &["add", "."]);
        g(&work, &["commit", "-m", "two"]);
        let two = g(&work, &["rev-parse", "--short", "HEAD"]);
        let log = format!(
            "# estado log v1\n2026-12-10T15:00:00+00:00 NEW_TASK 1 \"A\"\n2026-12-10T15:00:01+00:00 NEW_TASK 2 \"B\"\n2026-12-10T15:00:02+00:00 TASK_COMMITTED 1 {one}\n2026-12-10T15:00:03+00:00 TASK_COMMITTED 2 {two}\n"
        );
        let board = replay(&parse_all(&log));
        let mut cache = HashMap::new();
        let del = delivery_for(board.current(), &work, &mut cache);
        let id = |n| TaskId::top(n);
        assert!(del[&id(1)].committed && del[&id(1)].on_remote);
        assert!(del[&id(2)].committed && !del[&id(2)].on_remote);
    }
}
