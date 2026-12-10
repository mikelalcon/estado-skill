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

use super::glyphs::{self, ago, fit};
use crate::event::Stall;
use crate::ids::TaskId;
use crate::replay::{Board, Plan, Status, Task};
use crate::store::Store;
use crate::{clock, git, project, registry, status};

const POLL: Duration = Duration::from_millis(500);
const DELIVERY_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
pub struct Delivery {
    pub committed: bool,
    pub on_remote: bool,
    pub pr: Option<String>,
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

/// `left` padded so `right` sits at the right edge; `left` is cut first.
fn row(left: &str, right: &str, width: usize, style: Style) -> Line<'static> {
    let rw = right.width();
    let (left, right) = if right.is_empty() || rw + 3 > width {
        (fit(left, width), String::new())
    } else {
        (fit(left, width - rw - 1), right.to_string())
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

fn body_lines(v: &ProjectView, width: usize) -> Vec<Line<'static>> {
    let Some(plan) = v.board.plans.get(v.plan) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let open = plan.open_questions();
    if !open.is_empty() {
        out.push(Line::styled("❓ OPEN QUESTIONS", HEAD));
        for q in open {
            let task = q.task.map(|t| format!("task {t} · ")).unwrap_or_default();
            let right = format!("{task}{}", ago(q.asked, v.now));
            out.push(row(
                &format!("  {}  {}", q.q, q.text),
                &right,
                width,
                Style::new(),
            ));
        }
        out.push(Line::raw(""));
    }
    out.push(Line::styled("TASKS", HEAD));
    for t in plan.visible_tasks() {
        let indent = if t.id.is_sub() { "    " } else { "  " };
        let left = format!("{indent}{} {} {}", glyphs::status(t.status), t.id, t.title);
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
    let cmd = status::resume_command(s, registry::home().as_deref());
    Some(Line::styled(fit(&format!("▶ resume: {cmd}"), width), HEAD))
}

fn max_body_scroll(lines: usize, height: u16) -> u16 {
    lines.saturating_sub(height as usize).min(u16::MAX as usize) as u16
}

/// How far the body can scroll in `area`.
pub fn max_scroll(v: &ProjectView, area: Rect) -> u16 {
    let extra = 2 + u16::from(resume_line(v, 1).is_some());
    let h = area.height.saturating_sub(extra);
    max_body_scroll(body_lines(v, area.width as usize).len(), h)
}

pub fn render_project(f: &mut Frame, area: Rect, v: &ProjectView) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let resume = resume_line(v, w);
    let rows = Layout::vertical([
        Constraint::Length(1),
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
    let right = format!("{} {done}/{total}", glyphs::bar(done, total, 10));
    f.render_widget(
        Paragraph::new(row(&format!("estado · {}", v.name), &right, w, HEAD)),
        rows[0],
    );

    let lines = body_lines(v, w);
    let scroll = v.scroll.min(max_body_scroll(lines.len(), rows[1].height));
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), rows[1]);

    if let Some(r) = resume {
        f.render_widget(Paragraph::new(r), rows[2]);
    }
    let footer = fit(
        "[t] timeline  [p] past plans  [a] all projects  [q] quit",
        w,
    );
    f.render_widget(Paragraph::new(Line::styled(footer, DIM)), rows[3]);
}

fn log_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

fn render_all_placeholder(f: &mut Frame) {
    let a = f.area();
    let text = vec![
        Line::styled("estado · all projects", HEAD),
        Line::raw("The all projects screen comes in Task 11."),
        Line::styled("[q] quit", DIM),
    ];
    f.render_widget(Paragraph::new(text), a);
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
}

impl App {
    fn new(start: Start) -> std::io::Result<App> {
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
        };
        if let Start::Project(root) = start {
            app.name = project::name(&root);
            app.git_repo = git::is_repo(&root);
            let store = Store::new(root.clone());
            app.board = store
                .board()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            app.stamp = log_stamp(&store.log_path());
            app.root = Some(root);
            app.store = Some(store);
            app.refresh_delivery();
        }
        Ok(app)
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

    fn view(&self) -> ProjectView<'_> {
        ProjectView {
            name: &self.name,
            board: &self.board,
            plan: self.board.plans.len().saturating_sub(1),
            delivery: &self.delivery,
            git_repo: self.git_repo,
            now: clock::now().timestamp(),
            scroll: self.scroll,
        }
    }

    fn draw(&self, f: &mut Frame) {
        if self.store.is_none() {
            render_all_placeholder(f);
        } else {
            render_project(f, f.area(), &self.view());
        }
    }

    /// Returns true to quit.
    fn key(&mut self, k: KeyEvent, area: Rect) -> bool {
        if k.kind != KeyEventKind::Press {
            return false;
        }
        let max = if self.store.is_some() {
            max_scroll(&self.view(), area)
        } else {
            0
        };
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Char('j') | KeyCode::Down => self.scroll = (self.scroll + 1).min(max),
            KeyCode::Char('k') | KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            // Timeline, past plans and all projects arrive in Tasks 10 and 11.
            KeyCode::Char('t' | 'p' | 'a') => {}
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
        } else if app.poll_log() {
            dirty = true;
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
mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use unicode_width::UnicodeWidthStr;

    const LOG: &str = include_str!("../../tests/fixtures/viewer.log");

    fn lines(buf: &Buffer) -> Vec<String> {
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
            scroll: 0,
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
