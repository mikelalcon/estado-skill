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
        if f.contains(char::is_whitespace) {
            // `~` does not expand inside quotes, so keep the absolute path.
            return format!("cd \"{f}\" && ");
        }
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

fn stamp(at: jiff::Timestamp, now: jiff::Timestamp) -> String {
    let tz = jiff::tz::TimeZone::system();
    let z = at.to_zoned_datetime(tz.clone());
    if z.date() == now.to_zoned_datetime(tz).date() {
        z.strftime("%H:%M").to_string()
    } else {
        z.strftime("%m-%d %H:%M").to_string()
    }
}

fn timeline_items(plan: &Plan, n: usize, now: jiff::Timestamp) -> Vec<String> {
    plan.timeline
        .iter()
        .rev()
        .filter_map(|t| Some((t.at?, t.event.as_ref()?)))
        .take(n)
        .map(|(at, ev)| format!("{} {}", stamp(at, now), describe(ev)))
        .collect()
}

/// Leaf rule as in `Plan::counts`: a subtask, or a task without live subtasks.
fn is_leaf(plan: &Plan, t: &Task) -> bool {
    t.id.is_sub()
        || plan
            .children(t.id.task)
            .iter()
            .all(|c| c.status == Status::Cancelled)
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
    if cap && lines.len() > MAX_GROUP + 1 {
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
        .filter(|t| t.status == Status::Defined && is_leaf(plan, t))
        .take(3)
        .map(|t| format!("{} {}", t.id, quote(&t.title)))
        .collect();
    if !next.is_empty() {
        tail.push(format!("NEXT {}", next.join(" · ")));
    }
    if opts.git_repo {
        let ids: Vec<String> = tasks
            .iter()
            .filter(|t| t.status == Status::Done && t.commits.is_empty() && is_leaf(plan, t))
            .map(|t| t.id.to_string())
            .collect();
        if !ids.is_empty() {
            tail.push(format!("NOT_COMMITTED {}", ids.join(", ")));
        }
    }
    let last = timeline_items(plan, 5, opts.now);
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
        out.extend(full_sections(plan, opts.now));
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn full_sections(plan: &Plan, now: jiff::Timestamp) -> Vec<String> {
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
        timeline_items(plan, 20, now)
            .into_iter()
            .map(|l| format!("  {l}")),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts() -> jiff::Timestamp {
        "2026-12-10T15:00:00Z".parse().unwrap()
    }
    fn sess(agent: &str, folder: Option<&str>) -> Session {
        Session {
            agent: agent.into(),
            id: "abc".into(),
            folder: folder.map(String::from),
            at: ts(),
        }
    }

    #[test]
    fn describe_short_is_unchanged() {
        let ev = Event::Answer {
            q: "Q3".parse().unwrap(),
            summary: "zstd".into(),
        };
        assert_eq!(describe(&ev), "QUESTION_ANSWERED Q3 \"zstd\"");
    }

    #[test]
    fn describe_cuts_at_60_chars_on_char_boundary() {
        let ev = Event::Answer {
            q: "Q3".parse().unwrap(),
            summary: "éé🚀日本語".repeat(20),
        };
        let d = describe(&ev);
        assert_eq!(d.chars().count(), 60);
        assert!(d.ends_with('…'));
        assert!(d.starts_with("QUESTION_ANSWERED Q3 \"éé"));
    }

    #[test]
    fn resume_variants() {
        let home = Path::new("/Users/me");
        let h = Some(home);
        assert_eq!(
            resume_command(&sess("claude", Some("/Users/me/dev/x")), h),
            "cd ~/dev/x && claude --resume abc"
        );
        assert_eq!(
            resume_command(&sess("claude", Some("/Users/me")), h),
            "cd ~ && claude --resume abc"
        );
        assert_eq!(
            resume_command(&sess("claude", Some("/Users/mex/dev")), h),
            "cd /Users/mex/dev && claude --resume abc"
        );
        assert_eq!(
            resume_command(&sess("codex", Some("/srv/p")), h),
            "cd /srv/p && codex resume abc"
        );
        assert_eq!(
            resume_command(&sess("aider", Some("/srv/p")), h),
            "cd /srv/p && aider session abc"
        );
        assert_eq!(resume_command(&sess("aider", None), h), "aider session abc");
        assert_eq!(
            resume_command(&sess("claude", None), None),
            "claude --resume abc"
        );
        assert_eq!(
            resume_command(&sess("claude", Some("/Users/me/my dir")), h),
            "cd \"/Users/me/my dir\" && claude --resume abc"
        );
    }
}
