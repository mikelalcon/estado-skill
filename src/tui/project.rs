//! The project screen: open questions, task tree, delivery markers, decisions, resume command.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::all::{self, ProjectSummary};
use super::colors::styled;
use super::glyphs::{self, ago, fit};
use super::{card, plans, recent, timeline};
use crate::cli::Cmd;
use crate::commands;
use crate::event::Stall;
use crate::ids::{QId, TaskId};
use crate::replay::{Board, Plan, Status, Task};
use crate::store::{CmdError, Store};
use crate::{clock, git, project, registry, status};

/// Ages shown on screen are redrawn at least this often.
const AGE_EVERY: Duration = Duration::from_secs(60);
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
    /// The card of one task, opened from the project or a past-plan screen.
    Card(TaskId),
}

/// What a line of the project screen stands for. Selection is by identity, so it survives
/// a live reload that moves lines around.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Question(QId),
    Task(TaskId),
}

/// One screen line and what a click or Enter on it means. The renderer and the hit test
/// both read this list, so they cannot disagree.
pub struct BodyLine {
    pub line: Line<'static>,
    pub target: Option<Target>,
}

impl BodyLine {
    fn plain(line: Line<'static>) -> BodyLine {
        BodyLine { line, target: None }
    }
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
    pub selected: Option<Target>,
    /// One line shown in place of the footer.
    pub notice: Option<&'a str>,
    /// Hide done and cancelled tasks (and parents that have nothing pending below them).
    pub pending_only: bool,
    /// How many recent events to list under the tasks; 0 hides the panel.
    pub recent: usize,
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

fn task_right(plan: &Plan, t: &Task, v: &ProjectView, with_age: bool) -> String {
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
    if v.git_repo && plan.needs_commit(t) {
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
    if with_age && let Some(f) = card::finished_at(plan, t.id) {
        parts.push(ago(f, v.now));
    }
    parts.join(" ")
}

/// True when the view shows a plan that is not the board's current one.
fn is_past(v: &ProjectView) -> bool {
    v.plan + 1 < v.board.plans.len()
}

/// Ages on screen move once a minute: a redraw is due when `AGE_EVERY` passed since the last.
fn redraw_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= AGE_EVERY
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
fn question_lines(v: &ProjectView, width: usize, max_h: usize) -> Vec<BodyLine> {
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let open = plan.open_questions();
    if open.is_empty() || max_h < 2 {
        return Vec::new();
    }
    let past = is_past(v);
    let mut rows: Vec<BodyLine> = open
        .iter()
        .map(|q| {
            let task = q.task.map(|t| format!("task {t} · ")).unwrap_or_default();
            let right = format!("{task}{}", ago(q.asked, v.now));
            let mark = if q.recall_pending && !past {
                format!(" {}", glyphs::RECALL)
            } else {
                String::new()
            };
            BodyLine {
                line: row(
                    &format!("  {}{mark}  {}", q.q, q.text),
                    &right,
                    width,
                    Style::new(),
                ),
                target: Some(Target::Question(q.q)),
            }
        })
        .collect();
    let title = if past {
        "❓ QUESTIONS LEFT OPEN WHEN THIS PLAN ENDED"
    } else {
        "❓ OPEN QUESTIONS"
    };
    let mut out = vec![BodyLine::plain(Line::styled(title, HEAD))];
    if rows.len() + 2 > max_h {
        let keep = max_h.saturating_sub(2);
        let more = rows.len() - keep;
        rows.truncate(keep);
        out.extend(rows);
        out.push(BodyLine::plain(Line::styled(
            format!("  … {more} more"),
            DIM,
        )));
    } else {
        out.extend(rows);
        out.push(BodyLine::plain(Line::raw("")));
    }
    out
}

fn id_width<'a>(ids: impl Iterator<Item = &'a Task>) -> usize {
    ids.map(|t| t.id.to_string().width()).max().unwrap_or(0)
}

/// Tasks, decisions: the part that scrolls. Tasks are selectable; decisions are not.
fn body_lines(v: &ProjectView, width: usize) -> Vec<BodyLine> {
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    out.push(BodyLine::plain(Line::styled("TASKS", HEAD)));
    let all = plan.visible_tasks();
    let tasks: Vec<&Task> = if v.pending_only {
        let open = |t: &Task| !matches!(t.status, Status::Done | Status::Cancelled);
        all.iter()
            .copied()
            .filter(|t| {
                open(t) || (!t.id.is_sub() && plan.children(t.id.task).into_iter().any(&open))
            })
            .collect()
    } else {
        all.clone()
    };
    let hidden = all.len() - tasks.len();
    if v.pending_only {
        out[0] = BodyLine::plain(Line::styled(
            if hidden > 0 {
                format!("TASKS  (pending only · {hidden} hidden)")
            } else {
                "TASKS  (pending only)".to_string()
            },
            HEAD,
        ));
    }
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
        // The age goes first when the title would be cut for it.
        let full = task_right(plan, t, v, true);
        let right_max = width.saturating_sub(width * 40 / 100 + 1);
        let right = if full.width() <= right_max && left.width() + 1 + full.width() <= width {
            full
        } else {
            task_right(plan, t, v, false)
        };
        out.push(BodyLine {
            line: row(&left, &right, width, style),
            target: Some(Target::Task(t.id)),
        });
    }
    if !plan.decisions.is_empty() {
        out.push(BodyLine::plain(Line::raw("")));
        out.push(BodyLine::plain(Line::styled("DECISIONS", HEAD)));
        let skip = plan.decisions.len().saturating_sub(3);
        for d in &plan.decisions[skip..] {
            out.push(BodyLine::plain(row(
                &format!("  {}  {}", d.d, d.text),
                "",
                width,
                Style::new(),
            )));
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

/// Everything the project screen shows, laid out for `area`. Rendering and hit-testing
/// both start here.
struct Parts {
    /// Title, questions, body, resume, footer.
    rows: Vec<Rect>,
    questions: Vec<BodyLine>,
    body: Vec<BodyLine>,
    recent: Vec<Line<'static>>,
    resume: Option<Line<'static>>,
    /// The body scroll, clamped.
    scroll: u16,
}

/// Rows the task list keeps before the recent panel may take any: its header and two tasks.
const MIN_BODY: usize = 3;

/// The recent events panel (header first) for the live plan: at most a third of the
/// screen and never the task list's last `MIN_BODY` rows (`used` rows are taken by the
/// title, questions, resume line and footer); nothing when no event fits.
fn recent_lines(v: &ProjectView, area: Rect, used: usize) -> Vec<Line<'static>> {
    let free = (area.height as usize).saturating_sub(used + MIN_BODY);
    let room = (area.height as usize / 3).min(free);
    if v.recent == 0 || is_past(v) || room < 2 {
        return Vec::new();
    }
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let events = recent::lines(plan, v.now, v.recent.min(room - 1), area.width as usize);
    if events.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Line::styled(fit("RECENT", area.width as usize), HEAD)];
    out.extend(events);
    out
}

fn parts(v: &ProjectView, area: Rect) -> Parts {
    let w = area.width as usize;
    let resume = resume_line(v, w);
    let questions = question_lines(v, w, area.height as usize / 2);
    let used = 1 + questions.len() + usize::from(resume.is_some()) + 1;
    let recent = recent_lines(v, area, used);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(questions.len() as u16),
        Constraint::Min(0),
        Constraint::Length(recent.len() as u16),
        Constraint::Length(u16::from(resume.is_some())),
        Constraint::Length(1),
    ])
    .split(area)
    .to_vec();
    let body = body_lines(v, w);
    let scroll = v.scroll.min(max_body_scroll(body.len(), rows[2].height));
    Parts {
        rows,
        questions,
        body,
        recent,
        resume,
        scroll,
    }
}

/// How far the body can scroll in `area`.
pub fn max_scroll(v: &ProjectView, area: Rect) -> u16 {
    let p = parts(v, area);
    max_body_scroll(p.body.len(), p.rows[2].height)
}

/// The selectable items on screen, in reading order (questions, then tasks).
fn targets(v: &ProjectView, area: Rect) -> Vec<Target> {
    let p = parts(v, area);
    p.questions
        .iter()
        .chain(&p.body)
        .filter_map(|l| l.target)
        .collect()
}

/// What a left click at terminal cell (`x`, `y`) hits; `None` for headers, decisions,
/// blanks, the footer and anything outside the screen.
fn target_at(v: &ProjectView, area: Rect, x: u16, y: u16) -> Option<Target> {
    if area.width == 0 || area.height == 0 || x < area.x || x >= area.x + area.width {
        return None;
    }
    let p = parts(v, area);
    let within = |r: Rect| (y >= r.y && y - r.y < r.height).then(|| (y - r.y) as usize);
    if let Some(i) = within(p.rows[1]) {
        return p.questions.get(i)?.target;
    }
    let i = within(p.rows[2])?;
    p.body.get(p.scroll as usize + i)?.target
}

/// The body scroll that keeps the selected line visible, when it needs to change.
fn follow_scroll(v: &ProjectView, area: Rect) -> Option<u16> {
    let sel = v.selected?;
    let p = parts(v, area);
    let idx = p.body.iter().position(|l| l.target == Some(sel))?;
    let h = p.rows[2].height as usize;
    let top = p.scroll as usize;
    let new = if idx < top {
        // The first task keeps its TASKS header in view.
        if idx <= 1 { 0 } else { idx }
    } else if h > 0 && idx >= top + h {
        idx + 1 - h
    } else {
        return None;
    };
    Some(new.min(max_body_scroll(p.body.len(), p.rows[2].height) as usize) as u16)
}

/// The key hints for the bottom row: the richest variant that fits `w`, else the plainest
/// (cut). The last variant of each list is what the footer was before the `h` key, so `[q]`
/// shows at every width where it did then.
fn footer_text(past: bool, pending: bool, w: usize) -> String {
    let (long, short) = if pending {
        ("[h] show all", "[h] all")
    } else {
        ("[h] hide done", "[h] done")
    };
    let mut c: Vec<String> = if past {
        vec![
            format!("[enter] open  [tab] lists  [Esc] back  [t] timeline  {long}  [q] quit"),
            format!("[enter] open  [Esc] back  [t] timeline  {long}  [q] quit"),
            format!("[enter] open  [Esc] back  [t] timeline  {short}  [q] quit"),
            "[enter] open  [Esc] back  [t] timeline  [q] quit".into(),
        ]
    } else {
        vec![
            format!(
                "[enter] open  [tab] lists  [t] timeline  [p] past plans  [a] all  {long}  [q] quit"
            ),
            format!("[enter] open  [tab] lists  [t] timeline  [p] past  [a] all  {long}  [q] quit"),
            format!("[enter] open  [t] timeline  [p] past plans  [a] all  {long}  [q] quit"),
            format!("[enter] open  [t] timeline  [p] past  [a] all  {long}  [q] quit"),
            format!("[enter] open  [t] timeline  [p] past plans  [a] all  {short}  [q] quit"),
            format!("[enter] open  [t] timeline  [p] past  [a] all  {short}  [q] quit"),
            "[enter] open  [t] timeline  [p] past plans  [a] all  [q] quit".into(),
            "[enter] open  [t] timeline  [p] past  [a] all  [q] quit".into(),
        ]
    };
    // Widest first; stable, so equal widths keep the order above.
    c.sort_by_key(|t| std::cmp::Reverse(t.width()));
    let last = c.last().cloned().unwrap_or_default();
    fit(c.iter().find(|t| t.width() <= w).unwrap_or(&last), w)
}

pub fn render_project(f: &mut Frame, area: Rect, v: &ProjectView) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let Parts {
        rows,
        questions,
        body,
        recent,
        resume,
        scroll,
    } = parts(v, area);
    let shown = |l: BodyLine| {
        if l.target.is_some() && l.target == v.selected {
            l.line
                .patch_style(Style::new().add_modifier(Modifier::REVERSED))
        } else {
            l.line
        }
    };

    let (done, total) = v
        .board
        .plans
        .get(v.plan)
        .map(Plan::counts)
        .unwrap_or_default();
    let mut title = if is_past(v) {
        format!("estado · {} · plan {} (read-only)", v.name, v.plan + 1)
    } else {
        format!("estado · {}", v.name)
    };
    if v.board.detail {
        title.push_str(" · detail");
    }
    let right = format!("{} {done}/{total}", glyphs::bar(done, total, 10));
    let head = match &v.board.about {
        Some(about) => {
            // The description follows the name, dim, and is what gets cut.
            let mut line = row(&format!("{title} · {about}"), &right, w, HEAD);
            let left = line.spans.remove(0).content.into_owned();
            let parts = styled(left, &[(title.len(), HEAD)], DIM);
            line.spans.splice(0..0, parts.spans);
            line
        }
        None => row(&title, &right, w, HEAD),
    };
    f.render_widget(Paragraph::new(head), rows[0]);

    f.render_widget(
        Paragraph::new(questions.into_iter().map(shown).collect::<Vec<_>>()),
        rows[1],
    );
    f.render_widget(
        Paragraph::new(body.into_iter().map(shown).collect::<Vec<_>>()).scroll((scroll, 0)),
        rows[2],
    );

    f.render_widget(Paragraph::new(recent), rows[3]);
    if let Some(r) = resume {
        f.render_widget(Paragraph::new(r), rows[4]);
    }
    let footer = match v.notice {
        Some(n) => fit(n, w),
        None => footer_text(is_past(v), v.pending_only, w),
    };
    f.render_widget(Paragraph::new(Line::styled(footer, DIM)), rows[5]);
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
    /// The highlighted row on the plans and all-projects screens.
    cursor: usize,
    /// The selected line on the project and past-plan screens, by identity.
    selected: Option<Target>,
    /// Where `selected` last sat in the target list, for the fallback after it vanishes.
    sel_index: usize,
    /// The terminal area last seen, for selection upkeep outside key and mouse events.
    area: Rect,
    home: Option<PathBuf>,
    rows: Vec<ProjectSummary>,
    last_all: Instant,
    /// The open project came from the all projects screen, so Esc goes back there.
    from_all: bool,
    /// One-line message shown in place of the footer.
    notice: Option<String>,
    /// Where the open task card came from: screen, scroll, selection, selection index,
    /// and the plan the card reads from (pinned, so a new plan does not switch it).
    card_from: Option<(Screen, u16, Option<Target>, usize, usize)>,
    /// What the left button went down on: a click activates on release over the
    /// same line, so a drag (text selection) never sends a recall.
    pressed: Option<Target>,
    /// Show only pending and failed tasks. Lives as long as the viewer, not saved.
    pending_only: bool,
    /// How many recent events the project screen lists; see `ProjectView::recent`.
    recent: usize,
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
            cursor: 0,
            selected: None,
            sel_index: 0,
            area: Rect::new(0, 0, 80, 24),
            pressed: None,
            home,
            rows: Vec::new(),
            last_all: Instant::now(),
            from_all: false,
            notice: None,
            card_from: None,
            pending_only: false,
            recent: 0,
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
        self.cursor = 0;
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
            self.cursor = i;
        }
        self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        self.rows = rows;
        self.last_all = Instant::now();
    }

    fn key_all(&mut self, k: KeyEvent) -> bool {
        self.notice = None;
        match k.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Char('j') | KeyCode::Down => {
                self.cursor = (self.cursor + 1).min(self.rows.len().saturating_sub(1));
            }
            KeyCode::Char('k') | KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(r) = self.rows.get(self.cursor).filter(|r| !r.missing) {
                    let (root, name) = (r.root.clone(), r.name.clone());
                    match self.load_project(root) {
                        Ok(()) => self.from_all = true,
                        Err(e) => self.notice = Some(format!("cannot open {name}: {e}")),
                    }
                }
            }
            KeyCode::Char('f') => {
                if let (Some(r), Some(home)) = (self.rows.get(self.cursor), &self.home)
                    && r.missing
                {
                    let _ = registry::forget(home, &r.root);
                    let keep = self.rows.get(self.cursor + 1).map(|r| r.root.clone());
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
                let keep = self.rows.get(self.cursor).map(|r| r.root.clone());
                self.refresh_rows(keep);
                return true;
            }
            return false;
        }
        let Some(store) = &self.store else {
            return false;
        };
        let changed = log_stamp(&store.log_path()) != self.stamp;
        if changed {
            self.reload_board();
            self.reconcile_selection();
            self.clamp_card_scroll();
            return true;
        }
        if self.last_delivery.elapsed() >= DELIVERY_EVERY {
            self.refresh_delivery();
            return true;
        }
        false
    }

    /// A live reload may have shrunk the open card: keep its scroll inside it.
    fn clamp_card_scroll(&mut self) {
        if let Screen::Card(id) = self.screen {
            let max = self.card_plan().map_or(0, |p| {
                card::max_scroll(p, id, &clock::now(), self.area, self.on_remote(id))
            });
            self.scroll = self.scroll.min(max);
        }
    }

    /// Re-read the log into the board.
    fn reload_board(&mut self) {
        let Some(store) = &self.store else { return };
        self.stamp = log_stamp(&store.log_path());
        if let Ok(b) = store.board() {
            self.board = b;
        }
        self.refresh_delivery();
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
            selected: self.selected,
            notice: self.notice.as_deref(),
            pending_only: self.pending_only,
            recent: self.recent,
        }
    }

    /// The project or past-plan view on screen, if that is the current screen.
    fn project_view(&self) -> Option<ProjectView<'_>> {
        match self.screen {
            Screen::Project => Some(self.view(self.last_plan())),
            Screen::PastPlan(i) => Some(self.view(i)),
            _ => None,
        }
    }

    /// Keep `selected` pointing at something that is on screen: the same item when it still
    /// is, else the target now at its old position (the nearest one).
    fn reconcile_selection(&mut self) {
        let Some(sel) = self.selected else { return };
        let Some(v) = self.project_view() else { return };
        let ts = targets(&v, self.area);
        match ts.iter().position(|t| *t == sel) {
            Some(i) => self.sel_index = i,
            None => {
                let i = self.sel_index.min(ts.len().saturating_sub(1));
                self.selected = ts.get(i).copied();
                self.sel_index = i;
            }
        }
    }

    fn select(&mut self, t: Target) {
        self.selected = Some(t);
        if let Some(v) = self.project_view()
            && let Some(i) = targets(&v, self.area).iter().position(|x| *x == t)
        {
            self.sel_index = i;
        }
    }

    /// Move the selection `delta` targets, stopping at the ends, and scroll to keep it visible.
    /// Past the last target it still scrolls, so decisions below the tasks can be read.
    fn move_selection(&mut self, delta: i32) {
        let Some(v) = self.project_view() else { return };
        let ts = targets(&v, self.area);
        let max = max_scroll(&v, self.area);
        if ts.is_empty() {
            self.scroll = if delta > 0 {
                (self.scroll + 1).min(max)
            } else {
                self.scroll.saturating_sub(1)
            };
            return;
        }
        let cur = self
            .selected
            .and_then(|s| ts.iter().position(|t| *t == s))
            .or(self.selected.map(|_| self.sel_index.min(ts.len() - 1)));
        let new = match cur {
            None => 0,
            Some(i) => (i as i64 + delta as i64).clamp(0, ts.len() as i64 - 1) as usize,
        };
        let at_end = cur == Some(new);
        self.selected = Some(ts[new]);
        self.sel_index = new;
        if at_end && delta > 0 {
            self.scroll = (self.scroll + 1).min(max);
        } else if at_end && new == 0 {
            self.scroll = 0;
        } else if let Some(v) = self.project_view()
            && let Some(s) = follow_scroll(&v, self.area)
        {
            self.scroll = s;
        }
    }

    /// Tab: select the first item of the other list (open questions and tasks), or of the
    /// only list there is, and scroll it into view.
    fn jump_list(&mut self) {
        self.reconcile_selection();
        let Some(v) = self.project_view() else { return };
        let ts = targets(&v, self.area);
        let first_q = ts.iter().position(|t| matches!(t, Target::Question(_)));
        let first_t = ts.iter().position(|t| matches!(t, Target::Task(_)));
        let want = match self.selected {
            Some(Target::Question(_)) => first_t.or(first_q),
            Some(Target::Task(_)) => first_q.or(first_t),
            None => first_q.or(first_t),
        };
        let Some(i) = want else { return };
        self.selected = Some(ts[i]);
        self.sel_index = i;
        if let Some(v) = self.project_view()
            && let Some(s) = follow_scroll(&v, self.area)
        {
            self.scroll = s;
        }
    }

    /// Enter or click on a selected line.
    fn activate(&mut self, t: Target) {
        match t {
            Target::Question(q) => self.recall(q),
            Target::Task(id) => self.open_task(id),
        }
    }

    /// Open the card of task `id`, remembering where to come back to.
    fn open_task(&mut self, id: TaskId) {
        if !matches!(self.screen, Screen::Project | Screen::PastPlan(_)) {
            return;
        }
        let plan = match self.screen {
            Screen::PastPlan(i) => i,
            _ => self.last_plan(),
        };
        self.card_from = Some((
            self.screen,
            self.scroll,
            self.selected,
            self.sel_index,
            plan,
        ));
        self.screen = Screen::Card(id);
        self.scroll = 0;
    }

    /// Leave the card: same screen, scroll and selection as before.
    fn close_card(&mut self) {
        match self.card_from.take() {
            Some((screen, scroll, selected, idx, _)) => {
                self.screen = screen;
                self.scroll = scroll;
                self.selected = selected;
                self.sel_index = idx;
                self.reconcile_selection();
            }
            None => self.go(Screen::Project),
        }
    }

    /// The plan the open card reads from.
    fn card_plan(&self) -> Option<&Plan> {
        let i = self.card_from.map_or(self.last_plan(), |c| c.4);
        self.board.plans.get(i)
    }

    /// Ask the agent to put question `q` to the user again, through the same write path as
    /// `estado recall`. Whatever the store says about `q` now, not what the screen showed.
    fn recall(&mut self, q: QId) {
        if matches!(self.screen, Screen::PastPlan(_)) {
            self.notice = Some(format!(
                "{q} belongs to an older plan and cannot be recalled"
            ));
            return;
        }
        let (Some(store), Some(root)) = (&self.store, &self.root) else {
            return;
        };
        let notice = match commands::run_write(store, &Cmd::Recall { q }, root) {
            Ok(_) => format!("{q} queued for the agent"),
            Err(CmdError::Usage(m)) if m.contains("is not open") => {
                format!("{q} is no longer open")
            }
            Err(CmdError::Usage(m)) => m,
            Err(CmdError::Io(m)) => format!("could not write the log: {m}"),
        };
        self.notice = Some(notice);
        // Show the new state at once; the board may also have been stale.
        self.reload_board();
        self.reconcile_selection();
    }

    fn mouse(&mut self, m: MouseEvent, area: Rect) {
        self.area = area;
        let wheel = |code| KeyEvent::new(code, KeyModifiers::NONE);
        match m.kind {
            MouseEventKind::ScrollDown => {
                self.key(wheel(KeyCode::Char('j')), area);
            }
            MouseEventKind::ScrollUp => {
                self.key(wheel(KeyCode::Char('k')), area);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.notice = None;
                self.pressed = self
                    .project_view()
                    .and_then(|v| target_at(&v, area, m.column, m.row));
                if let Some(t) = self.pressed {
                    self.select(t);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let pressed = self.pressed.take();
                let hit = self
                    .project_view()
                    .and_then(|v| target_at(&v, area, m.column, m.row));
                if let (Some(t), Some(p)) = (hit, pressed)
                    && t == p
                {
                    self.activate(t);
                }
            }
            _ => {}
        }
    }

    /// The project row's git check for this task, so the card shows the same 🌐.
    fn on_remote(&self, id: TaskId) -> bool {
        self.delivery.get(&id).is_some_and(|d| d.on_remote)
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
                self.cursor,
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
            Screen::Plans => plans::render_plans(f, area, &self.board, self.cursor),
            Screen::Card(id) => {
                if let Some(p) = self.card_plan() {
                    card::render(
                        f,
                        area,
                        p,
                        id,
                        &clock::now(),
                        self.scroll,
                        self.on_remote(id),
                    );
                }
            }
        }
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.scroll = 0;
        self.selected = None;
        self.sel_index = 0;
    }

    /// Returns true to quit.
    fn key(&mut self, k: KeyEvent, area: Rect) -> bool {
        if k.kind != KeyEventKind::Press {
            return false;
        }
        self.area = area;
        self.notice = None;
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
            Screen::Card(id) => self.card_plan().map_or(0, |p| {
                card::max_scroll(p, id, &clock::now(), area, self.on_remote(id))
            }),
            Screen::Plans | Screen::All => 0,
        };
        let down = matches!(k.code, KeyCode::Char('j') | KeyCode::Down);
        let up = matches!(k.code, KeyCode::Char('k') | KeyCode::Up);
        match k.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return true,
            // Left arrow is a second Back key.
            KeyCode::Esc | KeyCode::Left => match self.screen {
                Screen::Card(_) => self.close_card(),
                Screen::Project if self.from_all => self.enter_all(),
                Screen::Project | Screen::All => {}
                Screen::PastPlan(_) => self.go(Screen::Plans),
                Screen::Timeline(i) if i < self.last_plan() => self.go(Screen::PastPlan(i)),
                _ => self.go(Screen::Project),
            },
            _ if self.screen == Screen::Plans && (down || up) => {
                let last = self.last_plan();
                self.cursor = if down {
                    (self.cursor + 1).min(last)
                } else {
                    self.cursor.saturating_sub(1)
                };
            }
            _ if matches!(self.screen, Screen::Project | Screen::PastPlan(_)) && (down || up) => {
                self.reconcile_selection();
                self.move_selection(if down { 1 } else { -1 });
            }
            KeyCode::Enter if matches!(self.screen, Screen::Project | Screen::PastPlan(_)) => {
                self.reconcile_selection();
                if let Some(t) = self.selected {
                    self.activate(t);
                }
            }
            // With two lists, both directions land on the other one.
            KeyCode::Tab | KeyCode::BackTab
                if matches!(self.screen, Screen::Project | Screen::PastPlan(_)) =>
            {
                self.jump_list();
            }
            KeyCode::Enter if self.screen == Screen::Plans => {
                let i = self.cursor.min(self.last_plan());
                // The current plan opens as the live project screen.
                if i < self.last_plan() {
                    self.go(Screen::PastPlan(i));
                } else {
                    self.go(Screen::Project);
                }
            }
            _ if matches!(self.screen, Screen::Card(_)) && !(down || up) => {}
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
                self.go(Screen::Plans);
                self.cursor = self.last_plan();
            }
            KeyCode::Char('a') => self.enter_all(),
            KeyCode::Char('h') if matches!(self.screen, Screen::Project | Screen::PastPlan(_)) => {
                self.pending_only = !self.pending_only;
                self.reconcile_selection();
                if let Some(v) = self.project_view() {
                    self.scroll = self.scroll.min(max_scroll(&v, area));
                }
            }
            _ => {}
        }
        false
    }
}

/// Does this mouse event do anything? Plain moves and drags do not.
fn mouse_changes_screen(kind: MouseEventKind) -> bool {
    matches!(
        kind,
        MouseEventKind::ScrollDown
            | MouseEventKind::ScrollUp
            | MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left)
    )
}

/// Set by SIGTERM/SIGHUP: the loop then leaves normally, so the terminal is restored
/// (raw mode, alternate screen, mouse capture) instead of left in mouse mode.
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn request_stop(_sig: libc::c_int) {
    STOP.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn stop_signals() -> [libc::c_int; 2] {
    [libc::SIGTERM, libc::SIGHUP]
}

fn install_stop_handlers() {
    for sig in stop_signals() {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(sig, request_stop as *const () as libc::sighandler_t);
        }
    }
}

fn restore_stop_handlers() {
    for sig in stop_signals() {
        // SAFETY: back to the default action.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
        }
    }
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    let mut dirty = true;
    let mut last_draw = Instant::now();
    loop {
        if STOP.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        if dirty || redraw_due(last_draw, Instant::now()) {
            terminal.draw(|f| app.draw(f))?;
            dirty = false;
            last_draw = Instant::now();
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
                Event::Mouse(m) => {
                    let size = terminal.size()?;
                    app.mouse(m, Rect::new(0, 0, size.width, size.height));
                    // Mouse capture reports every move; only these change the screen.
                    dirty |= mouse_changes_screen(m.kind);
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
pub fn run(start: Start, recent: usize) -> std::io::Result<()> {
    let mut app = App::new(start)?;
    app.recent = recent;
    let mut terminal = ratatui::init();
    // ratatui's panic hook restores the screen; mouse capture is ours to release too.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
        previous(info);
    }));
    install_stop_handlers();
    let result = crossterm::execute!(std::io::stdout(), EnableMouseCapture)
        .and_then(|()| event_loop(&mut terminal, &mut app));
    restore_stop_handlers();
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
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
            selected: None,
            notice: None,
            pending_only: false,
            recent: 0,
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

    fn ago_log() -> String {
        let d = "2026-12-08T12:00:00+00:00";
        format!(
            "# estado log v1\n{d} NEW_TASK 1 \"Alpha done\"\n{d} TASK_DONE 1\n\
{d} NEW_TASK 2 \"Beta failed\"\n{d} TASK_FAILED 2 \"x\"\n\
{d} NEW_TASK 3 \"Gamma cancelled\"\n{d} TASK_CANCELLED 3 \"x\"\n\
{d} NEW_TASK 4 \"Delta working\"\n{d} TASK_STARTED 4\n\
{d} NEW_TASK 5 \"Eps stalled\"\n{d} TASK_STARTED 5\n{d} TASK_STALLED 5 \"zz\"\n\
{d} NEW_TASK 6 \"Zeta defined\"\n\
{d} NEW_TASK 7 \"Eta reopened\"\n{d} TASK_DONE 7\n2026-12-09T12:00:00+00:00 TASK_PROGRESS 7 50% \"more\"\n"
        )
    }

    #[test]
    fn finished_rows_end_with_their_age_and_others_have_none() {
        let l = draw(&ago_log(), 60, 24, false);
        for (n, word) in [("Alpha", "2d ago"), ("Beta", "2d ago"), ("Gamma", "2d ago")] {
            let r = find(&l, n);
            assert!(r.ends_with(word), "{r}");
        }
        for n in ["Delta", "Eps", "Zeta", "Eta"] {
            assert!(!find(&l, n).contains("ago"), "{}", find(&l, n));
        }
    }

    #[test]
    fn age_is_dropped_before_the_title_is_cut() {
        let log = ago_log();
        // "  ✅ 1 Alpha done" is 17 cells wide; with " 2d ago" it needs 24.
        for w in 17..40u16 {
            let l = draw(&log, w, 24, false);
            for s in &l {
                assert!(s.width() <= w as usize, "{w}: {s}");
            }
            let r = find(&l, "Alpha");
            if r.contains("ago") {
                assert!(r.contains("Alpha done"), "{w}: {r}");
            }
            if w < 24 {
                assert!(!r.contains("ago"), "{w}: {r}");
            }
        }
        assert!(find(&draw(&log, 24, 24, false), "Alpha").ends_with("2d ago"));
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
            selected: None,
            notice: None,
            pending_only: false,
            recent: 0,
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
        assert_eq!((app.screen, app.cursor), (Screen::Plans, 1));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.cursor, 1, "clamped at the last plan");
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.cursor, 0);
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.cursor, 0, "clamped at the first plan");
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
    fn header_marks_detail_mode_only_when_on() {
        let base = "# estado log v1\n2026-12-10T10:00:00+00:00 NEW_TASK 1 \"A\"\n";
        let off = draw(base, 80, 20, false);
        assert!(!off[0].contains("detail"), "{}", off[0]);
        let on = format!("{base}2026-12-10T10:01:00+00:00 DETAIL_ON\n");
        let l = draw(&on, 80, 20, false);
        assert!(l[0].contains("· detail"), "{}", l[0]);
        let l = draw(
            &format!("{on}2026-12-10T10:02:00+00:00 DETAIL_OFF\n"),
            80,
            20,
            false,
        );
        assert!(!l[0].contains("detail"), "{}", l[0]);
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
            f.contains("[Esc] back  [t] timeline  [h] hide done  [q] quit") && !f.contains("[a]"),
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
        assert!(app.rows[app.cursor].missing);
        press(&mut app, KeyCode::Char('f'));
        let left = registry::list(home.path());
        assert_eq!(left.len(), 3);
        assert!(!left.contains(&roots[0]), "D is forgotten");
        assert_eq!(app.rows.len(), 3);
        assert!(app.cursor < 3);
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
        assert_eq!((app.screen, app.cursor), (Screen::All, 2));
        // [a] from a project starts on that project's row.
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.cursor, 1);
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
    fn redraw_due_every_minute() {
        let t0 = Instant::now();
        assert!(!redraw_due(t0, t0 + AGE_EVERY - Duration::from_millis(1)));
        assert!(redraw_due(t0, t0 + AGE_EVERY));
        assert!(!redraw_due(t0 + AGE_EVERY, t0));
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

    // ---- selection, mouse, recall ----

    const T: &str = "2026-01-01T10:00:0";
    const SEL_LOG: &str = "# estado log v1\n\
2026-01-01T10:00:00+00:00 NEW_TASK 1 \"alpha\"\n\
2026-01-01T10:00:01+00:00 NEW_TASK 2 \"beta\"\n\
2026-01-01T10:00:02+00:00 OPEN_QUESTION Q1 1 \"Keep it?\"\n\
2026-01-01T10:00:03+00:00 OPEN_QUESTION Q2 2 \"Drop it?\"\n\
2026-01-01T10:00:04+00:00 DECISION D1 Q2 2 \"chose beta\"\n";

    fn append(d: &tempfile::TempDir, text: &str) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(d.path().join(".estado/log"))
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn log_text(d: &tempfile::TempDir) -> String {
        std::fs::read_to_string(d.path().join(".estado/log")).unwrap()
    }

    fn recalled(d: &tempfile::TempDir) -> usize {
        log_text(d).matches("QUESTION_RECALLED").count()
    }

    fn button(app: &mut App, kind: MouseEventKind, x: u16, y: u16) {
        app.mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            Rect::new(0, 0, 80, 20),
        );
    }

    fn mouse_down(app: &mut App, x: u16, y: u16) {
        button(app, MouseEventKind::Down(MouseButton::Left), x, y);
    }

    fn mouse_up(app: &mut App, x: u16, y: u16) {
        button(app, MouseEventKind::Up(MouseButton::Left), x, y);
    }

    fn click(app: &mut App, x: u16, y: u16) {
        mouse_down(app, x, y);
        mouse_up(app, x, y);
    }

    fn wheel(app: &mut App, kind: MouseEventKind) {
        app.mouse(
            MouseEvent {
                kind,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            Rect::new(0, 0, 80, 20),
        );
    }

    fn row_of(app: &App, needle: &str) -> u16 {
        screen_lines(app)
            .iter()
            .position(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?}")) as u16
    }

    fn q(n: u32) -> Target {
        Target::Question(QId(n))
    }
    fn task(n: u32) -> Target {
        Target::Task(TaskId::top(n))
    }

    #[test]
    fn jk_visit_targets_only_and_stop_at_ends() {
        let (_d, mut app) = app_with(SEL_LOG);
        assert_eq!(app.selected, None);
        let mut seen = Vec::new();
        for _ in 0..6 {
            press(&mut app, KeyCode::Char('j'));
            seen.push(app.selected.unwrap());
        }
        assert_eq!(seen, [q(1), q(2), task(1), task(2), task(2), task(2)]);
        for _ in 0..8 {
            press(&mut app, KeyCode::Up);
        }
        assert_eq!(app.selected, Some(q(1)), "stops at the first target");
    }

    #[test]
    fn scroll_follows_selection() {
        let (_d, mut app) = app_with(&many_tasks_log(30));
        assert_eq!(app.scroll, 0);
        for _ in 0..25 {
            press(&mut app, KeyCode::Char('j'));
        }
        assert!(app.scroll > 0);
        let l = screen_lines(&app);
        assert!(l.iter().any(|s| s.contains("task number 24")), "{l:#?}");
        for _ in 0..30 {
            press(&mut app, KeyCode::Char('k'));
        }
        assert_eq!(app.scroll, 0);
        assert_eq!(app.selected, Some(q(1)));
    }

    #[test]
    fn selected_line_is_highlighted() {
        let (_d, mut app) = app_with(SEL_LOG);
        press(&mut app, KeyCode::Char('j'));
        let mut t = Terminal::new(TestBackend::new(80, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let y = row_of(&app, "Keep it?");
        let cell = &t.backend().buffer()[(3, y)];
        assert!(cell.modifier.contains(Modifier::REVERSED));
        let other = &t.backend().buffer()[(3, row_of(&app, "Drop it?"))];
        assert!(!other.modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_drag_selects_but_never_recalls() {
        let (d, mut app) = app_with(SEL_LOG);
        let y1 = row_of(&app, "Keep it?");
        let y2 = row_of(&app, "beta");
        // Down on the question, released on another line: no recall.
        mouse_down(&mut app, 4, y1);
        assert_eq!(app.selected, Some(q(1)), "the press still selects");
        mouse_up(&mut app, 4, y2);
        assert_eq!(recalled(&d), 0);
        // A release with no press of ours (the press was elsewhere) does nothing.
        mouse_up(&mut app, 4, y1);
        assert_eq!(recalled(&d), 0);
        // Down and up on the same line is a click.
        click(&mut app, 4, y1);
        assert_eq!(recalled(&d), 1);
    }

    #[test]
    fn only_clicks_and_wheel_redraw() {
        assert!(mouse_changes_screen(MouseEventKind::Down(
            MouseButton::Left
        )));
        assert!(mouse_changes_screen(MouseEventKind::Up(MouseButton::Left)));
        assert!(mouse_changes_screen(MouseEventKind::ScrollDown));
        assert!(mouse_changes_screen(MouseEventKind::ScrollUp));
        assert!(!mouse_changes_screen(MouseEventKind::Moved));
        assert!(!mouse_changes_screen(MouseEventKind::Drag(
            MouseButton::Left
        )));
    }

    #[test]
    fn sigterm_and_sighup_ask_the_loop_to_leave() {
        for sig in stop_signals() {
            STOP.store(false, std::sync::atomic::Ordering::SeqCst);
            install_stop_handlers();
            // SAFETY: raises a signal that now only sets a flag.
            unsafe {
                libc::raise(sig);
            }
            assert!(STOP.load(std::sync::atomic::Ordering::SeqCst), "{sig}");
            restore_stop_handlers();
        }
        STOP.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn click_activates_question_and_ignores_other_lines() {
        let (d, mut app) = app_with(SEL_LOG);
        for needle in [
            "OPEN QUESTIONS",
            "TASKS",
            "DECISIONS",
            "chose beta",
            "[enter]",
        ] {
            let y = row_of(&app, needle);
            click(&mut app, 4, y);
            assert_eq!(app.selected, None, "{needle}");
        }
        let blank = screen_lines(&app)
            .iter()
            .position(|s| s.is_empty())
            .unwrap() as u16;
        click(&mut app, 4, blank);
        click(&mut app, 4, 19);
        click(&mut app, 200, 3);
        click(&mut app, 4, 500);
        assert_eq!((app.selected, recalled(&d)), (None, 0));
        let y = row_of(&app, "Keep it?");
        click(&mut app, 4, y);
        assert_eq!(app.selected, Some(q(1)));
        assert_eq!(recalled(&d), 1);
        assert_eq!(app.notice.as_deref(), Some("Q1 queued for the agent"));
        // A click on a task selects it and writes nothing.
        let y = row_of(&app, "beta");
        click(&mut app, 4, y);
        assert_eq!((app.selected, recalled(&d)), (Some(task(2)), 1));
    }

    #[test]
    fn wheel_moves_selection() {
        let (_d, mut app) = app_with(SEL_LOG);
        wheel(&mut app, MouseEventKind::ScrollDown);
        wheel(&mut app, MouseEventKind::ScrollDown);
        assert_eq!(app.selected, Some(q(2)));
        wheel(&mut app, MouseEventKind::ScrollUp);
        assert_eq!(app.selected, Some(q(1)));
    }

    #[test]
    fn selection_survives_reload_that_shifts_lines() {
        let (d, mut app) = app_with(SEL_LOG);
        for _ in 0..4 {
            press(&mut app, KeyCode::Char('j'));
        }
        assert_eq!(app.selected, Some(task(2)));
        let before = row_of(&app, "beta");
        append(&d, &format!("{T}5+00:00 NEW_SUBTASK 1.1 \"inserted\"\n"));
        assert!(app.poll_log());
        assert_eq!(app.selected, Some(task(2)));
        assert_eq!(row_of(&app, "beta"), before + 1);
        // A click right after the shift lands on what is drawn now.
        let y = row_of(&app, "inserted");
        click(&mut app, 4, y);
        assert_eq!(app.selected, Some(Target::Task("1.1".parse().unwrap())));
    }

    #[test]
    fn vanished_selection_falls_back_to_nearest() {
        let (d, mut app) = app_with(SEL_LOG);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected, Some(q(2)));
        append(&d, &format!("{T}5+00:00 QUESTION_ANSWERED Q2 \"no\"\n"));
        app.poll_log();
        assert_eq!(app.selected, Some(task(1)), "the target now at its place");
        // Everything gone: nothing selected, nothing panics.
        append(&d, &format!("{T}6+00:00 CLEAN_TASKS \"fresh\"\n"));
        app.poll_log();
        assert_eq!(app.selected, None);
        press(&mut app, KeyCode::Enter);
        click(&mut app, 1, 1);
    }

    #[test]
    fn enter_on_open_question_writes_one_recall() {
        let (d, mut app) = app_with(SEL_LOG);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(recalled(&d), 1);
        assert_eq!(app.notice.as_deref(), Some("Q1 queued for the agent"));
        let l = screen_lines(&app);
        assert!(find(&l, "Keep it?").contains('💬'), "{l:#?}");
        assert!(!find(&l, "Drop it?").contains('💬'), "{l:#?}");
        assert_eq!(l.last().unwrap(), "Q1 queued for the agent", "{l:#?}");
        // Enter again: already pending, nothing more written.
        press(&mut app, KeyCode::Enter);
        assert_eq!(recalled(&d), 1);
        // Delivered: the marker goes away.
        append(&d, &format!("{T}9+00:00 QUESTION_DELIVERED Q1\n"));
        app.poll_log();
        press(&mut app, KeyCode::Char('j'));
        let l = screen_lines(&app);
        assert!(!l.iter().any(|s| s.contains('💬')), "{l:#?}");
        assert!(find(&l, "[enter] open").contains("[t] timeline"), "{l:#?}");
    }

    #[test]
    fn enter_on_question_answered_meanwhile_writes_nothing() {
        let (d, mut app) = app_with(SEL_LOG);
        press(&mut app, KeyCode::Char('j'));
        append(&d, &format!("{T}5+00:00 QUESTION_ANSWERED Q1 \"yes\"\n"));
        let before = log_text(&d);
        // The viewer has not reloaded yet: its screen still shows Q1 open.
        press(&mut app, KeyCode::Enter);
        assert_eq!(log_text(&d), before);
        assert_eq!(app.notice.as_deref(), Some("Q1 is no longer open"));
        let l = screen_lines(&app);
        assert!(l.last().unwrap().contains("no longer open"), "{l:#?}");
        assert!(!l.iter().any(|s| s.contains("Keep it?")), "{l:#?}");
    }

    #[test]
    fn past_plan_questions_are_not_recallable() {
        let (d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::PastPlan(0));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected, Some(q(1)));
        let before = log_text(&d);
        press(&mut app, KeyCode::Enter);
        assert_eq!(log_text(&d), before);
        assert!(app.notice.as_deref().unwrap().contains("older plan"));
        let l = screen_lines(&app);
        assert!(l.last().unwrap().contains("older plan"), "{l:#?}");
        let y = row_of(&app, "Left open?");
        click(&mut app, 4, y);
        assert_eq!(log_text(&d), before);
    }

    #[test]
    fn enter_on_task_opens_card_and_esc_returns_with_selection_and_scroll() {
        let (d, mut app) = app_with(SEL_LOG);
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        app.scroll = 2;
        let before = log_text(&d);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        let l = screen_lines(&app);
        assert!(l[0].starts_with("┌ 1 alpha"), "{l:#?}");
        assert!(l.last().unwrap().contains("[Esc/←] back"), "{l:#?}");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Project);
        assert_eq!((app.selected, app.scroll), (Some(task(1)), 2));
        assert_eq!(log_text(&d), before);
        // A click on a task opens it too.
        app.scroll = 0;
        let y = row_of(&app, "beta");
        click(&mut app, 4, y);
        assert_eq!(app.screen, Screen::Card(TaskId::top(2)));
    }

    #[test]
    fn past_plan_task_opens_card_and_esc_returns_to_that_plan() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected, Some(task(1)));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        assert!(screen_lines(&app)[0].starts_with("┌ 1 oldtask"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::PastPlan(0));
        assert_eq!(app.selected, Some(task(1)));
    }

    #[test]
    fn recent_panel_shows_latest_events_above_the_footer() {
        let (d, mut app) = app_with(SEL_LOG);
        let l = screen_lines(&app);
        assert!(!l.iter().any(|s| s.starts_with("RECENT")), "{l:#?}");
        app.recent = 3;
        let l = screen_lines(&app);
        let h = l.iter().position(|s| s == "RECENT").expect("RECENT header");
        assert_eq!(h, l.len() - 5, "header, 3 events, footer: {l:#?}");
        assert!(l[h + 1].contains("2  decided D1: chose beta"), "{l:#?}");
        assert!(l[h + 2].contains("2  asked Q2: Drop it?"), "{l:#?}");
        assert!(l[h + 3].contains("1  asked Q1: Keep it?"), "{l:#?}");
        assert!(l[h + 1].contains(" ago "), "{l:#?}");
        assert!(l.last().unwrap().contains("[q] quit"), "{l:#?}");
        // The panel is not clickable.
        let before = log_text(&d);
        let sel = app.selected;
        click(&mut app, 12, h as u16 + 2);
        assert_eq!((app.screen, app.selected), (Screen::Project, sel));
        assert_eq!(log_text(&d), before);
    }

    #[test]
    fn recent_panel_is_only_on_the_live_plan() {
        let (_d, mut app) = app_with(TWO_PLANS);
        app.recent = 10;
        let l = screen_lines(&app);
        let h = l.iter().position(|s| s == "RECENT").expect("RECENT header");
        assert!(l[h + 1].contains("2  created"), "{l:#?}");
        assert!(!l.iter().any(|s| s.contains("oldtask")), "{l:#?}");
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::PastPlan(0));
        let l = screen_lines(&app);
        assert!(!l.iter().any(|s| s == "RECENT"), "{l:#?}");
    }

    #[test]
    fn recent_panel_takes_at_most_a_third_of_the_screen() {
        let mut log = String::from("# estado log v1\n");
        for i in 1..=14 {
            log.push_str(&format!(
                "2026-01-01T10:00:{i:02}+00:00 NEW_TASK {i} \"task{i}\"\n"
            ));
        }
        let (_d, mut app) = app_with(&log);
        app.recent = 10;
        let l = screen_lines(&app);
        let h = l.iter().position(|s| s == "RECENT").expect("RECENT header");
        // 20 rows: a third is 6, the header and 5 events.
        assert_eq!(l.len() - 1 - h, 6, "{l:#?}");
        assert!(l[h + 1].contains("14  created"), "{l:#?}");
        assert!(l[h + 5].contains("10  created"), "{l:#?}");
        // The task list keeps the rest and still scrolls to its last task.
        for _ in 0..20 {
            press(&mut app, KeyCode::Char('j'));
        }
        let l = screen_lines(&app);
        let last = l
            .iter()
            .position(|s| s.contains("task14"))
            .expect("task14 in view");
        assert!(last < h, "{l:#?}");
    }

    #[test]
    fn recent_panel_leaves_the_task_list_room_under_many_questions() {
        let mut log = String::from("# estado log v1\n");
        for i in 1..=14 {
            log.push_str(&format!(
                "2026-01-01T10:00:{i:02}+00:00 NEW_TASK {i} \"task{i}\"\n"
            ));
        }
        for i in 1..=12 {
            log.push_str(&format!(
                "2026-01-01T10:01:{i:02}+00:00 OPEN_QUESTION Q{i} 1 \"question {i}?\"\n"
            ));
        }
        let (_d, mut app) = app_with(&log);
        app.recent = 10;
        let l = screen_lines(&app);
        let tasks = l
            .iter()
            .position(|s| s.starts_with("TASKS"))
            .expect("TASKS");
        let h = l.iter().position(|s| s == "RECENT").expect("RECENT header");
        // 20 rows: title, 10 question rows, then the task list keeps 3 rows (its header
        // and two tasks) and the panel gets the 5 rows before the footer.
        assert_eq!(h - tasks, 3, "{l:#?}");
        assert!(l[tasks + 1].contains("task1"), "{l:#?}");
        assert_eq!(l.len() - 1 - h, 5, "{l:#?}");
    }

    #[test]
    fn title_row_shows_the_project_description_dim() {
        let log = "# estado log v1\n\
2026-12-10T10:00:00+00:00 NEW_TASK 1 \"alpha\"\n\
2026-12-10T10:01:00+00:00 PROJECT_ABOUT \"A voxel RPG for the family\"\n";
        let (_d, app) = app_with(log);
        let mut t = Terminal::new(TestBackend::new(80, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer();
        let l = lines(buf);
        let at = l[0]
            .find(" · A voxel RPG for the family")
            .expect("description");
        assert!(l[0].starts_with("estado · "), "{l:#?}");
        assert!(l[0].ends_with("0/1"), "the progress bar stays: {l:#?}");
        let x = l[0][..at].width() as u16 + 3;
        assert_eq!(buf[(x, 0)].fg, Color::DarkGray);
        assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
        // A narrow window cuts the description, not the bar.
        let mut t = Terminal::new(TestBackend::new(40, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let l = lines(t.backend().buffer());
        assert!(l[0].contains('…') && l[0].ends_with("0/1"), "{l:#?}");
    }

    #[test]
    fn tab_jumps_between_the_question_and_task_lists() {
        let (d, mut app) = app_with(SEL_LOG);
        let before = log_text(&d);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected, Some(q(1)), "from nothing: the first list");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected, Some(task(1)));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected, Some(task(2)));
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected, Some(q(1)), "back to the top of the questions");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::BackTab);
        assert_eq!(app.selected, Some(task(1)), "Shift-Tab goes the other way");
        assert_eq!(app.screen, Screen::Project);
        assert_eq!(log_text(&d), before, "Tab only moves the selection");
        // The hint shows where it fits next to the full labels.
        assert!(footer_text(false, false, 100).contains("[tab] lists"));
        assert!(footer_text(true, false, 80).contains("[tab] lists"));
        assert!(!footer_text(false, false, 80).contains("[tab]"));
        // On a card Tab does nothing.
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
    }

    #[test]
    fn tab_with_one_list_goes_to_its_first_item() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected, Some(task(2)));
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected, Some(task(2)));
    }

    #[test]
    fn left_arrow_goes_back_like_esc() {
        let (_d, mut app) = app_with(TWO_PLANS);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        assert!(screen_lines(&app).last().unwrap().contains("[Esc/←] back"));
        assert!(!press(&mut app, KeyCode::Left));
        assert_eq!(app.screen, Screen::PastPlan(0), "card back to its list");
        assert_eq!(app.selected, Some(task(1)));
        assert!(!press(&mut app, KeyCode::Left));
        assert_eq!(app.screen, Screen::Plans);
        assert!(!press(&mut app, KeyCode::Left));
        assert_eq!(app.screen, Screen::Project);
        assert!(!press(&mut app, KeyCode::Left), "top screen does nothing");
        assert_eq!(app.screen, Screen::Project);
    }

    #[test]
    fn card_survives_the_task_vanishing_and_tiny_terminals() {
        let (_d, mut app) = app_with(SEL_LOG);
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        append(&_d, &format!("{T}6+00:00 DELETE_TASK 1\n"));
        app.poll_log();
        assert!(screen_lines(&app)[1].contains("no longer in this plan"));
        let tiny = Rect::new(0, 0, 3, 2);
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE), tiny);
        let mut t = Terminal::new(TestBackend::new(3, 2)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let mut t = Terminal::new(TestBackend::new(1, 1)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Project);
    }

    fn long_log() -> String {
        let mut log = String::from(SEL_LOG);
        for i in 0..40 {
            log.push_str(&format!(
                "2026-01-01T10:{:02}:00+00:00 TASK_PROGRESS 1 {}% \"step {i}\"\n",
                i + 1,
                i
            ));
        }
        log
    }

    #[test]
    fn card_scrolls_with_j_and_k_and_clamps_after_a_reload() {
        let (d, mut app) = app_with(&long_log());
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        assert_eq!(app.scroll, 0);
        let top = screen_lines(&app);
        assert!(top.iter().any(|l| l.contains("step 0")), "{top:#?}");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Down);
        assert_eq!(app.scroll, 2);
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.scroll, 1);
        for _ in 0..200 {
            press(&mut app, KeyCode::Char('j'));
        }
        assert!(app.scroll > 20);
        let end = screen_lines(&app);
        assert!(end.iter().any(|l| l.contains("created")), "{end:#?}");
        // The card shrinks (the task is deleted): scroll is clamped at once.
        append(&d, &format!("{T}9+00:00 DELETE_TASK 1\n"));
        assert!(app.poll_log());
        assert_eq!(app.scroll, 0);
    }

    #[test]
    fn click_on_the_card_does_not_reach_rows_underneath() {
        let (d, mut app) = app_with(SEL_LOG);
        let y = row_of(&app, "alpha");
        click(&mut app, 4, y);
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        let before = log_text(&d);
        for y in 0..20 {
            for x in [1, 4, 30] {
                click(&mut app, x, y);
            }
        }
        assert_eq!(app.screen, Screen::Card(TaskId::top(1)));
        assert_eq!(log_text(&d), before);
    }

    #[test]
    fn card_stays_on_its_plan_when_a_new_plan_appears() {
        let (d, mut app) = app_with(SEL_LOG);
        let y = row_of(&app, "alpha");
        click(&mut app, 4, y);
        append(
            &d,
            &format!("{T}5+00:00 CLEAN_TASKS \"fresh\"\n{T}6+00:00 NEW_TASK 1 \"gamma\"\n"),
        );
        assert!(app.poll_log());
        assert_eq!(app.board.plans.len(), 2);
        let l = screen_lines(&app);
        assert!(l[0].contains("1 alpha"), "{l:#?}");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Project);
        assert!(screen_lines(&app).iter().any(|l| l.contains("gamma")));
    }

    #[test]
    fn selection_resets_between_screens() {
        let (_d, mut app) = app_with(SEL_LOG);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.selected, None);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.screen, Screen::Timeline(0));
    }

    #[test]
    fn tiny_terminal_clicks_and_keys_do_not_panic() {
        let (_d, mut app) = app_with(SEL_LOG);
        let tiny = Rect::new(0, 0, 3, 2);
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE), tiny);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), tiny);
        app.mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 1,
                row: 1,
                modifiers: KeyModifiers::NONE,
            },
            Rect::new(0, 0, 0, 0),
        );
    }

    const PEND_LOG: &str = "# estado log v1\n\
2026-01-01T10:00:00+00:00 NEW_TASK 1 \"donep\"\n\
2026-01-01T10:00:01+00:00 NEW_SUBTASK 1.1 \"donesub\"\n\
2026-01-01T10:00:02+00:00 SUBTASK_DONE 1.1 \"ok\"\n\
2026-01-01T10:00:03+00:00 TASK_DONE 1 \"ok\"\n\
2026-01-01T10:00:04+00:00 NEW_TASK 2 \"mixedp\"\n\
2026-01-01T10:00:05+00:00 NEW_SUBTASK 2.1 \"pendsub\"\n\
2026-01-01T10:00:06+00:00 NEW_SUBTASK 2.2 \"donesub2\"\n\
2026-01-01T10:00:07+00:00 SUBTASK_DONE 2.2 \"ok\"\n\
2026-01-01T10:00:08+00:00 TASK_DONE 2 \"ok\"\n\
2026-01-01T10:00:09+00:00 NEW_TASK 3 \"failedt\"\n\
2026-01-01T10:00:10+00:00 TASK_FAILED 3 \"boom\"\n\
2026-01-01T10:00:11+00:00 NEW_TASK 4 \"stalledt\"\n\
2026-01-01T10:00:12+00:00 TASK_STALLED 4 \"stuck\"\n\
2026-01-01T10:00:13+00:00 NEW_TASK 5 \"busyt\"\n\
2026-01-01T10:00:14+00:00 TASK_PROGRESS 5 30% \"half\"\n\
2026-01-01T10:00:15+00:00 NEW_TASK 6 \"definedt\"\n\
2026-01-01T10:00:16+00:00 NEW_TASK 7 \"cancelledt\"\n\
2026-01-01T10:00:17+00:00 TASK_CANCELLED 7 \"no\"\n\
2026-01-01T10:00:18+00:00 NEW_TASK 8 \"donet\"\n\
2026-01-01T10:00:19+00:00 TASK_DONE 8 \"ok\"\n";

    fn has(app: &App, needle: &str) -> bool {
        screen_lines(app).iter().any(|s| s.contains(needle))
    }

    #[test]
    fn h_shows_only_pending_and_failed_and_toggles_back() {
        let (_d, mut app) = app_with(PEND_LOG);
        let all = screen_lines(&app);
        assert!(all.iter().any(|s| s == "TASKS" || s.trim_end() == "TASKS"));
        for n in [
            "donep",
            "donesub",
            "mixedp",
            "donesub2",
            "donet",
            "cancelledt",
        ] {
            assert!(has(&app, n), "{n}");
        }
        press(&mut app, KeyCode::Char('h'));
        let l = screen_lines(&app);
        for n in [
            "mixedp", "pendsub", "failedt", "stalledt", "busyt", "definedt",
        ] {
            assert!(has(&app, n), "{n} in {l:#?}");
        }
        for n in ["donep", "donesub", "donesub2", "donet", "cancelledt"] {
            assert!(!has(&app, n), "{n} in {l:#?}");
        }
        assert!(has(&app, "TASKS  (pending only · 5 hidden)"), "{l:#?}");
        // the overall count and the footer are unchanged / switched
        assert!(l[0].contains("/"), "{l:#?}");
        assert!(l.last().unwrap().contains("[h] show all"), "{l:#?}");
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(screen_lines(&app), all);
        assert!(all.last().unwrap().contains("[h] hide done"), "{all:#?}");
    }

    #[test]
    fn pending_mode_keeps_the_overall_count() {
        let (_d, mut app) = app_with(PEND_LOG);
        let before = screen_lines(&app)[0].clone();
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(screen_lines(&app)[0], before);
    }

    #[test]
    fn narrow_footer_still_has_the_h_key() {
        let (_d, app) = app_with(PEND_LOG);
        let mut t = Terminal::new(TestBackend::new(70, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let l = lines(t.backend().buffer());
        assert!(l.last().unwrap().contains("[h] hide done"), "{l:#?}");
    }

    #[test]
    fn selection_on_a_task_that_gets_hidden_moves_to_a_visible_one() {
        let (_d, mut app) = app_with(PEND_LOG);
        app.select(Target::Task(TaskId::top(8)));
        press(&mut app, KeyCode::Char('h'));
        // Task 8 was the last row; the nearest visible target is the last one left.
        assert_eq!(app.selected, Some(task(6)));
    }

    #[test]
    fn click_in_pending_mode_hits_the_filtered_row() {
        let (_d, mut app) = app_with(PEND_LOG);
        press(&mut app, KeyCode::Char('h'));
        let y = row_of(&app, "failedt");
        click(&mut app, 6, y);
        assert_eq!(app.screen, Screen::Card(TaskId::top(3)));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Project);
        assert!(app.pending_only);
        assert!(!has(&app, "donet"));
    }

    #[test]
    fn mode_survives_timeline_and_back() {
        let (_d, mut app) = app_with(PEND_LOG);
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('h'));
        assert!(app.pending_only, "h does nothing on the timeline");
        press(&mut app, KeyCode::Esc);
        assert!(app.pending_only);
        assert!(!has(&app, "donet"));
    }

    #[test]
    fn past_plan_footer_and_filter() {
        let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"olddone\"\n\
2026-12-10T15:00:10+00:00 TASK_DONE 1 \"ok\"\n\
2026-12-10T15:00:20+00:00 NEW_TASK 2 \"oldopen\"\n\
2026-12-10T15:01:00+00:00 CLEAN_TASKS \"fresh\"\n\
2026-12-10T15:03:00+00:00 NEW_TASK 1 \"newtask\"\n";
        let (_d, mut app) = app_with(log);
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.screen, Screen::PastPlan(_)));
        assert!(has(&app, "[h] hide done"));
        assert!(has(&app, "olddone") && has(&app, "oldopen"));
        press(&mut app, KeyCode::Char('h'));
        assert!(has(&app, "[h] show all"));
        assert!(!has(&app, "olddone"), "{:#?}", screen_lines(&app));
        assert!(has(&app, "oldopen"));
        assert!(has(&app, "TASKS  (pending only · 1 hidden)"));
    }

    #[test]
    fn footer_never_loses_quit_where_it_fitted_before() {
        let old_long = "[enter] open  [t] timeline  [p] past plans  [a] all  [q] quit";
        let old_short = "[enter] open  [t] timeline  [p] past  [a] all  [q] quit";
        let old_past = "[enter] open  [Esc] back  [t] timeline  [q] quit";
        for pending in [false, true] {
            for w in 40..=120usize {
                let f = footer_text(false, pending, w);
                assert!(f.width() <= w, "{w}: {f}");
                let old = if w >= 62 { old_long } else { old_short };
                if old.width() <= w {
                    assert!(f.ends_with("[q] quit"), "{w} pending={pending}: {f}");
                    assert!(f.contains("[h]") || w < 65, "{w}: {f}");
                }
                let p = footer_text(true, pending, w);
                assert!(p.width() <= w, "{w}: {p}");
                if old_past.width() <= w {
                    assert!(p.ends_with("[q] quit"), "{w} pending={pending}: {p}");
                }
            }
        }
        // Wide windows show the full hint.
        assert!(footer_text(false, false, 80).contains("[h] hide done"));
        assert!(footer_text(false, true, 80).contains("[h] show all"));
    }
}
