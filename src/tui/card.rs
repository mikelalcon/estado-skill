//! The task card: everything the log knows about one task, on one scrollable screen.

use jiff::ZonedDateTime;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::glyphs::{self, clean, fit};
use crate::event::{Event, Stall};
use crate::ids::{QId, TaskId};
use crate::replay::{Plan, QState, Status, TimelineItem};
use crate::status;

const DIM: Style = Style::new().fg(Color::DarkGray);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Defined => "DEFINED",
        Status::InProgress => "IN PROGRESS",
        Status::Stalled => "STALLED",
        Status::Done => "DONE",
        Status::Failed => "FAILED",
        Status::Cancelled => "CANCELLED",
    }
}

/// The task an event is about directly.
fn event_task(ev: &Event) -> Option<TaskId> {
    use Event::*;
    match ev {
        NewTask { id, .. }
        | Rename { id, .. }
        | Start { id }
        | Progress { id, .. }
        | Stall { id, .. }
        | Resume { id, .. }
        | Done { id, .. }
        | Fail { id, .. }
        | Cancel { id, .. }
        | Delete { id, .. }
        | Committed { id, .. }
        | NoCommit { id, .. }
        | Pushed { id, .. }
        | Pr { id, .. } => Some(*id),
        Ask { task, .. } | Decide { task, .. } => *task,
        _ => None,
    }
}

fn event_question(ev: &Event) -> Option<QId> {
    match ev {
        Event::Ask { q, .. }
        | Event::Answer { q, .. }
        | Event::Retire { q, .. }
        | Event::Recalled { q }
        | Event::Delivered { q } => Some(*q),
        _ => None,
    }
}

/// `HH:MM` for today, `MM-DD HH:MM` for another day, in `now`'s zone.
fn when(at: jiff::Timestamp, now: &ZonedDateTime) -> String {
    let z = at.to_zoned_datetime(now.time_zone().clone());
    if z.date() == now.date() {
        z.strftime("%H:%M").to_string()
    } else {
        z.strftime("%m-%d %H:%M").to_string()
    }
}

fn span(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        s if s < 60 => "<1m".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s => format!("{}d {}h", s / 86_400, s % 86_400 / 3600),
    }
}

/// Word-wrap `text` after `prefix`; continuation lines are indented under the text.
/// No line is wider than `width` cells.
fn wrap(prefix: &str, text: &str, width: usize) -> Vec<String> {
    let prefix = clean(prefix);
    let indent = if prefix.width() + 1 < width {
        prefix.width()
    } else {
        0
    };
    let prefix = if indent == 0 { String::new() } else { prefix };
    let avail = width.saturating_sub(indent).max(1);
    let mut rows: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut used = 0;
    for word in clean(text).split_whitespace() {
        let w = word.width();
        if used > 0 && used + 1 + w <= avail {
            cur.push(' ');
            cur.push_str(word);
            used += 1 + w;
            continue;
        }
        if used > 0 {
            rows.push(std::mem::take(&mut cur));
            used = 0;
        }
        // A word wider than a row is cut across rows.
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if used + cw > avail && used > 0 {
                rows.push(std::mem::take(&mut cur));
                used = 0;
            }
            cur.push(c);
            used += cw;
        }
    }
    rows.push(cur);
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| {
            let lead = if i == 0 {
                prefix.clone()
            } else {
                " ".repeat(indent)
            };
            fit(&format!("{lead}{r}"), width)
        })
        .collect()
}

fn items_for(plan: &Plan, id: TaskId) -> Vec<(&TimelineItem, &Event)> {
    let own_questions: Vec<QId> = plan
        .questions
        .values()
        .filter(|q| q.task == Some(id))
        .map(|q| q.q)
        .collect();
    plan.timeline
        .iter()
        .filter_map(|it| it.event.as_ref().map(|e| (it, e)))
        .filter(|(_, e)| {
            event_task(e) == Some(id)
                || event_question(e).is_some_and(|q| own_questions.contains(&q))
        })
        .collect()
}

/// The whole card, wrapped to `width` columns. Never panics; no line is wider than `width`.
pub fn lines(plan: &Plan, id: TaskId, now: ZonedDateTime, width: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let Some(task) = plan.task(id) else {
        for l in wrap("", &format!("Task {id} is no longer in this plan"), width) {
            out.push(Line::styled(l, DIM));
        }
        return out;
    };
    let plain = |out: &mut Vec<Line<'static>>, prefix: &str, text: &str| {
        for l in wrap(prefix, text, width) {
            out.push(Line::raw(l));
        }
    };
    let head = |out: &mut Vec<Line<'static>>, name: &str| {
        out.push(Line::styled(fit(&format!("── {name}"), width), DIM));
    };

    // Header.
    let mut header = format!("{id} {} · {}", task.title, status_name(task.status));
    if let Some(p) = plan.pct(id) {
        header.push_str(&format!(" {p}%"));
    }
    if plan.ready_to_resume(id) {
        header.push_str(" · ready to resume");
    }
    for l in wrap("", &header, width) {
        out.push(Line::styled(l, BOLD));
    }

    // Times, from the plan's own timeline.
    let items = items_for(plan, id);
    let at = |pick: fn(&Event) -> bool, last: bool| {
        let mut it = items
            .iter()
            .filter(|(_, e)| pick(e))
            .filter_map(|(i, _)| i.at);
        if last { it.next_back() } else { it.next() }
    };
    let started = at(|e| matches!(e, Event::Start { .. }), false);
    let finished = if matches!(
        task.status,
        Status::Done | Status::Failed | Status::Cancelled
    ) {
        at(
            |e| {
                matches!(
                    e,
                    Event::Done { .. } | Event::Fail { .. } | Event::Cancel { .. }
                )
            },
            true,
        )
    } else {
        None
    };
    let mut times = vec![format!("defined {}", when(task.created, &now))];
    if let Some(s) = started {
        times.push(format!("started {}", when(s, &now)));
    }
    if task.status == Status::Stalled {
        let t = at(|e| matches!(e, Event::Stall { .. }), true).unwrap_or(task.updated);
        let on = match &task.stall {
            Some(Stall::Question(q)) => format!(" on {q}"),
            Some(Stall::Text(s)) => format!(" on {s}"),
            None => String::new(),
        };
        times.push(format!("stalled {}{on}", when(t, &now)));
    }
    if let Some(f) = finished {
        let name = status_name(task.status).to_lowercase();
        times.push(format!("{name} {}", when(f, &now)));
    }
    if let Some(s) = started {
        match finished {
            Some(f) => times.push(format!("took {}", span(f.as_second() - s.as_second()))),
            None => times.push(format!(
                "{} so far",
                span(now.timestamp().as_second() - s.as_second())
            )),
        }
    }
    for l in wrap("", &times.join(" · "), width) {
        out.push(Line::styled(l, DIM));
    }

    // Progress, oldest first.
    let progress: Vec<_> = items
        .iter()
        .filter_map(|(it, e)| match e {
            Event::Progress { pct, msg, slow, .. } => Some((it.at, *pct, msg, slow)),
            _ => None,
        })
        .collect();
    if !progress.is_empty() {
        head(&mut out, "progress");
        for (t, pct, msg, slow) in progress {
            let t = t.map_or("--:--".to_string(), |t| when(t, &now));
            let slow = slow
                .as_ref()
                .map_or(String::new(), |s| format!("   (slow: {s})"));
            plain(&mut out, "", &format!("{t} {pct}% {msg}{slow}"));
        }
    }

    // Questions on this task.
    let questions: Vec<_> = plan
        .questions
        .values()
        .filter(|q| q.task == Some(id))
        .collect();
    if !questions.is_empty() {
        head(&mut out, "questions");
        for q in questions {
            let state = match &q.state {
                QState::Open => "OPEN".to_string(),
                QState::Answered(_) => "ANSWERED".to_string(),
                QState::Retired(_) => "RETIRED".to_string(),
            };
            let recall = if q.recall_pending {
                format!(" {}", glyphs::RECALL)
            } else {
                String::new()
            };
            let tail = match &q.state {
                QState::Open => String::new(),
                QState::Answered(s) => format!(" -> {s}"),
                QState::Retired(s) => format!(" ({s})"),
            };
            plain(
                &mut out,
                "",
                &format!("{} {state}{recall} {}{tail}", q.q, q.text),
            );
        }
    }

    // Decisions on this task.
    let decisions: Vec<_> = plan
        .decisions
        .iter()
        .filter(|d| d.task == Some(id))
        .collect();
    if !decisions.is_empty() {
        head(&mut out, "decisions");
        for d in decisions {
            plain(&mut out, "", &format!("{} {}", d.d, d.text));
        }
    }

    // Delivery.
    let mut delivery: Vec<String> = task.commits.iter().map(|c| format!("💾 {c}")).collect();
    if let Some(p) = &task.pushed {
        delivery.push(format!("🌐 {p}"));
    }
    if let Some(pr) = &task.pr {
        delivery.push(format!("🔀#{pr}"));
    }
    if task.commits.is_empty() && task.no_commit {
        delivery.push("no commit needed".into());
    }
    if !delivery.is_empty() {
        head(&mut out, "delivery");
        plain(&mut out, "", &delivery.join(" "));
    }

    // Subtasks (parents only).
    if !id.is_sub() {
        let kids = plan.children(id.task);
        if !kids.is_empty() {
            head(&mut out, "subtasks");
            for k in kids {
                plain(
                    &mut out,
                    &format!("{} ", glyphs::status(k.status)),
                    &format!("{} {}", k.id, k.title),
                );
            }
        }
    }

    // History: every log line about this task, oldest first.
    if !items.is_empty() {
        head(&mut out, "history");
        for (it, e) in &items {
            let t = it.at.map_or("--:--".to_string(), |t| when(t, &now));
            plain(&mut out, "", &format!("{t} {}", status::describe(e)));
        }
    }
    out
}

const FOOTER: &str = "[j/k] scroll  [Esc] back  [q] quit";

fn split(area: Rect) -> (Rect, Rect) {
    let rows = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(area);
    (rows[0], rows[1])
}

/// How far the card can scroll in `area`.
pub fn max_scroll(plan: &Plan, id: TaskId, now: &ZonedDateTime, area: Rect) -> u16 {
    let (body, _) = split(area);
    let n = lines(plan, id, now.clone(), body.width as usize).len();
    n.saturating_sub(body.height as usize)
        .min(u16::MAX as usize) as u16
}

pub fn render(
    f: &mut Frame,
    area: Rect,
    plan: &Plan,
    id: TaskId,
    now: &ZonedDateTime,
    scroll: u16,
) {
    let (body, footer) = split(area);
    let all = lines(plan, id, now.clone(), body.width as usize);
    let max = all.len().saturating_sub(body.height as usize);
    let scroll = (scroll as usize).min(max) as u16;
    f.render_widget(Paragraph::new(all).scroll((scroll, 0)), body);
    f.render_widget(
        Paragraph::new(Line::styled(fit(FOOTER, footer.width as usize), DIM)),
        footer,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;

    const LOG: &str = "# estado log v1\n\
2026-12-10T09:00:00+00:00 NEW_TASK 9 \"World saving\"\n\
2026-12-10T10:00:00+00:00 NEW_SUBTASK 9.1 \"Chunk file format\"\n\
2026-12-10T10:00:00+00:00 NEW_SUBTASK 9.2 \"Region index\"\n\
2026-12-10T10:05:00+00:00 SUBTASK_STARTED 9.2\n\
2026-12-10T10:30:00+00:00 SUBTASK_PROGRESS 9.2 20% \"format drafted\"\n\
2026-12-10T10:40:00+00:00 SUBTASK_COMMITTED 9.2 a1b2c3d\n\
2026-12-10T10:45:00+00:00 SUBTASK_PUSHED 9.2 origin/main\n\
2026-12-10T10:46:00+00:00 SUBTASK_PR 9.2 41\n\
2026-12-10T10:50:00+00:00 OPEN_QUESTION Q3 9.2 \"Index regions by name or by coordinates?\"\n\
2026-12-10T10:55:00+00:00 DECISION D2 Q3 9.2 \"zstd: 2x faster load\"\n\
2026-12-10T11:00:00+00:00 SUBTASK_PROGRESS 9.2 40% \"chunk format read back OK\" \"big test world\"\n\
2026-12-10T11:01:00+00:00 SUBTASK_STALLED 9.2 Q3\n";

    fn plan() -> Plan {
        replay(&parse_all(LOG)).plans.pop().unwrap()
    }

    fn now() -> ZonedDateTime {
        "2026-12-10T11:07:00+00:00[UTC]".parse().unwrap()
    }

    fn text(plan: &Plan, id: &str, w: usize) -> Vec<String> {
        lines(plan, id.parse().unwrap(), now(), w)
            .iter()
            .map(|l| l.to_string())
            .collect()
    }

    #[test]
    fn stalled_subtask_card() {
        let l = text(&plan(), "9.2", 80);
        let all = l.join("\n");
        assert_eq!(l[0], "9.2 Region index · STALLED 40%", "{all}");
        assert!(l[1].contains("defined 10:00"), "{all}");
        assert!(l[1].contains("started 10:05"), "{all}");
        assert!(l[1].contains("stalled 11:01 on Q3"), "{all}");
        assert!(l[1].contains("1h 2m so far"), "{all}");
        let p20 = all.find("10:30 20% format drafted").expect(&all);
        let p40 = all
            .find("11:00 40% chunk format read back OK (slow: big test world)")
            .expect(&all);
        assert!(p20 < p40);
        assert!(all.contains("Q3 OPEN Index regions"), "{all}");
        assert!(all.contains("D2 zstd: 2x faster load"), "{all}");
        assert!(all.contains("💾 a1b2c3d 🌐 origin/main 🔀#41"), "{all}");
        let h = all.find("── history").expect(&all);
        let hist = &all[h..];
        assert!(
            hist.find("10:05").unwrap() < hist.find("11:01").unwrap(),
            "{all}"
        );
        assert!(hist.contains("SUBTASK_COMMITTED"), "{all}");
    }

    #[test]
    fn parent_lists_subtasks_and_old_times_show_the_date() {
        let l = text(&plan(), "9", 80).join("\n");
        assert!(l.contains("── subtasks"), "{l}");
        assert!(l.contains("⬜ 9.1 Chunk file format"), "{l}");
        assert!(l.contains("⏳ 9.2 Region index"), "{l}");
        let next_day: ZonedDateTime = "2026-12-12T09:00:00+00:00[UTC]".parse().unwrap();
        let l = lines(&plan(), "9.2".parse().unwrap(), next_day, 80)[1].to_string();
        assert!(l.contains("defined 12-10 10:00"), "{l}");
    }

    #[test]
    fn missing_task_and_narrow_widths_never_panic() {
        assert_eq!(text(&plan(), "7", 40).len(), 1);
        let long = "x".repeat(200);
        let log = format!(
            "# estado log v1\n2026-12-10T10:00:00+00:00 NEW_TASK 1 \"{long}\"\n\
2026-12-10T10:01:00+00:00 TASK_PROGRESS 1 5% \"{long}\" \"{long}\"\n\
2026-12-10T10:02:00+00:00 OPEN_QUESTION Q1 1 \"{long} \u{1f4be}\u{1f4be}\"\n"
        );
        let p = replay(&parse_all(&log)).plans.pop().unwrap();
        for w in [0, 1, 2, 3, 5, 30, 80, 300] {
            for id in ["1", "2"] {
                for l in text(&p, id, w) {
                    assert!(l.width() <= w, "w={w}: {l:?}");
                }
            }
        }
        for w in [0, 1, 7, 30] {
            for l in text(&plan(), "9.2", w) {
                assert!(l.width() <= w, "w={w}: {l:?}");
            }
        }
    }
}
