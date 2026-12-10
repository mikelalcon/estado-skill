//! `estado status`: the compact restore summary (names only, no icons).

use std::path::{Path, PathBuf};

use crate::event::{Event, Stall};
use crate::format::{Token, render_entry};
use crate::replay::{Board, Plan, QState, Session, Status, Task};

const MAX_LINES: usize = 30;
const MAX_GROUP: usize = 8;
const DESCRIBE_MAX: usize = 60;

pub struct StatusOpts {
    pub full: bool,
    pub now: jiff::Timestamp,
    pub home: Option<PathBuf>,
    pub git_repo: bool,
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

fn clip(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// The log line without its timestamp, cut to 60 characters.
pub fn describe(ev: &Event) -> String {
    let args: Vec<Token> = ev.args();
    let line = render_entry("", ev.name(), &args);
    clip(line.trim_start().to_string(), DESCRIBE_MAX)
}

pub fn resume_command(s: &Session, home: Option<&Path>) -> String {
    let cd = s.folder.as_deref().map(|f| {
        let shown = match home.and_then(|h| h.to_str()).filter(|h| !h.is_empty()) {
            Some(h) if f == h => "~".to_string(),
            Some(h) if f.strip_prefix(h).is_some_and(|r| r.starts_with('/')) => {
                format!("~{}", &f[h.len()..])
            }
            _ => f.to_string(),
        };
        format!("cd {shown} && ")
    });
    let cd = cd.unwrap_or_default();
    match s.agent.as_str() {
        "claude" => format!("{cd}claude --resume {}", s.id),
        "codex" => format!("{cd}codex resume {}", s.id),
        other => format!("{cd}{other} session {}", s.id),
    }
}

fn hhmm(at: jiff::Timestamp) -> String {
    at.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%H:%M")
        .to_string()
}

fn timeline_items(plan: &Plan, n: usize) -> Vec<String> {
    plan.timeline
        .iter()
        .rev()
        .filter_map(|t| Some((t.at?, t.event.as_ref()?)))
        .take(n)
        .map(|(at, ev)| format!("{} {}", hhmm(at), describe(ev)))
        .collect()
}

fn stalled_line(plan: &Plan, t: &Task) -> String {
    let mut s = format!("STALLED {} {}", t.id, quote(&t.title));
    match &t.stall {
        Some(Stall::Question(q)) => {
            let state = plan.questions.get(q).map(|x| &x.state);
            match state {
                Some(QState::Answered(a)) => {
                    s.push_str(&format!(" ready to resume ({q} ANSWERED {})", quote(a)))
                }
                Some(QState::Retired(a)) => {
                    s.push_str(&format!(" ready to resume ({q} RETIRED {})", quote(a)))
                }
                _ => s.push_str(&format!(" waiting on {q}")),
            }
        }
        Some(Stall::Text(r)) => s.push_str(&format!(" {}", quote(r))),
        None => {}
    }
    s
}

fn in_progress_line(plan: &Plan, t: &Task) -> String {
    let mut s = format!("IN_PROGRESS {} {}", t.id, quote(&t.title));
    if let Some(p) = plan.pct(t.id) {
        s.push_str(&format!(" {p}%"));
    }
    if let Some(m) = &t.msg {
        s.push_str(&format!(" {}", quote(m)));
    }
    if let Some(sl) = &t.slow {
        s.push_str(&format!(" slow: {}", quote(sl)));
    }
    s
}

fn state_name(s: Status) -> &'static str {
    match s {
        Status::Defined => "DEFINED",
        Status::InProgress => "IN_PROGRESS",
        Status::Stalled => "STALLED",
        Status::Done => "DONE",
        Status::Failed => "FAILED",
        Status::Cancelled => "CANCELLED",
    }
}

/// Lines of one group; beyond `MAX_GROUP` they collapse into a "more" line when `cap`.
fn push_group(out: &mut Vec<String>, lines: Vec<String>, cap: bool) {
    if cap && lines.len() > MAX_GROUP {
        let more = lines.len() - MAX_GROUP;
        out.extend(lines.into_iter().take(MAX_GROUP));
        out.push(format!("… {more} more (estado status --full)"));
    } else {
        out.extend(lines);
    }
}

pub fn render(board: &Board, name: &str, opts: &StatusOpts) -> String {
    let plan = board.current();
    let (done, total) = plan.counts();
    let mut head = vec![format!(
        "estado · {name} · plan {} · {done}/{total} done",
        plan.number
    )];

    let questions: Vec<String> = plan
        .open_questions()
        .into_iter()
        .map(|q| {
            let mut s = format!("OPEN_QUESTION {} {}", q.q, quote(&q.text));
            if let Some(t) = q.task {
                s.push_str(&format!(" task {t}"));
            }
            s
        })
        .collect();
    head.extend(questions);

    let tasks = plan.visible_tasks();
    let stalled: Vec<String> = tasks
        .iter()
        .filter(|t| t.status == Status::Stalled)
        .map(|t| stalled_line(plan, t))
        .collect();
    let working: Vec<String> = tasks
        .iter()
        .filter(|t| t.status == Status::InProgress)
        .map(|t| in_progress_line(plan, t))
        .collect();

    let mut tail = Vec::new();
    let next: Vec<String> = tasks
        .iter()
        .filter(|t| {
            t.status == Status::Defined && (t.id.is_sub() || plan.children(t.id.task).is_empty())
        })
        .take(3)
        .map(|t| format!("{} {}", t.id, quote(&t.title)))
        .collect();
    if !next.is_empty() {
        tail.push(format!("NEXT {}", next.join(" · ")));
    }
    if opts.git_repo {
        let ids: Vec<String> = tasks
            .iter()
            .filter(|t| t.status == Status::Done && t.commits.is_empty())
            .map(|t| t.id.to_string())
            .collect();
        if !ids.is_empty() {
            tail.push(format!("NOT_COMMITTED {}", ids.join(", ")));
        }
    }
    let last = timeline_items(plan, 5);
    if !last.is_empty() {
        tail.push(format!("LAST {}", last.join(" · ")));
    }
    let mut newest: Vec<&Session> = Vec::new();
    for s in plan.sessions.iter().rev() {
        if !newest.iter().any(|n| n.agent == s.agent) {
            newest.push(s);
        }
    }
    newest.sort_by_key(|s| std::cmp::Reverse(s.at));
    for s in newest.into_iter().take(2) {
        tail.push(format!(
            "RESUME {}",
            resume_command(s, opts.home.as_deref())
        ));
    }

    let uncapped = head.len() + stalled.len() + working.len() + tail.len();
    let cap = !opts.full && uncapped > MAX_LINES;
    let mut out = head;
    push_group(&mut out, stalled, cap);
    push_group(&mut out, working, cap);
    out.extend(tail);

    if opts.full {
        out.extend(full_sections(plan));
    }
    let _ = opts.now;
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn full_sections(plan: &Plan) -> Vec<String> {
    let mut out = vec![String::new(), "TASKS".to_string()];
    let line = |t: &Task, indent: &str| {
        let mut s = format!(
            "{indent}{} {} {}",
            t.id,
            quote(&t.title),
            state_name(t.status)
        );
        if let Some(p) = plan.pct(t.id) {
            s.push_str(&format!(" {p}%"));
        }
        if !t.commits.is_empty() {
            s.push_str(&format!(" commit {}", t.commits.join(",")));
        }
        s
    };
    for t in plan.visible_tasks().into_iter().filter(|t| !t.id.is_sub()) {
        out.push(line(t, "  "));
        for c in plan.children(t.id.task) {
            out.push(line(c, "    "));
        }
    }
    if !plan.questions.is_empty() {
        out.push("QUESTIONS".to_string());
        for q in plan.questions.values() {
            let st = match &q.state {
                QState::Open => "OPEN".to_string(),
                QState::Answered(a) => format!("ANSWERED {}", quote(a)),
                QState::Retired(a) => format!("RETIRED {}", quote(a)),
            };
            out.push(format!("  {} {} {st}", q.q, quote(&q.text)));
        }
    }
    if !plan.decisions.is_empty() {
        out.push("DECISIONS".to_string());
        for d in &plan.decisions {
            out.push(format!("  {} {}", d.d, quote(&d.text)));
        }
    }
    out.push("EVENTS".to_string());
    out.extend(
        timeline_items(plan, 20)
            .into_iter()
            .map(|l| format!("  {l}")),
    );
    out
}
