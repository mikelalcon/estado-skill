//! The question card: one question with the agent's pick, how sure it is, the options and
//! why it asks, and the replies the user can send from here (the agent confirms in chat).

use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding, Paragraph};

use super::card::{wrap, wrap_lines};
use super::colors::{priority_style, sure_style};
use super::glyphs::{self, ago, fit};
use crate::event::ReplyKind;
use crate::ids::QId;
use crate::replay::{Plan, QState, Question};

const DIM: Style = Style::new().fg(Color::DarkGray);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

/// The card body for `q`, `width` columns wide; empty when the plan has no such question.
pub fn lines(plan: &Plan, q: QId, now: Timestamp, width: usize) -> Vec<Line<'static>> {
    let Some(x) = plan.questions.get(&q) else {
        return vec![Line::styled(
            fit(&format!("{q} is no longer in this plan."), width),
            DIM,
        )];
    };
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut about = vec![format!("asked {}", ago(x.asked, now))];
    if let Some(t) = x.task {
        let title = plan
            .tasks
            .get(&t)
            .map_or(String::new(), |k| format!(" \"{}\"", k.title));
        about.insert(0, format!("task {t}{title}"));
    }
    for l in wrap("", &about.join(" · "), width) {
        out.push(Line::styled(l, DIM));
    }
    out.push(Line::raw(""));
    for l in wrap_lines(&x.text, width) {
        out.push(Line::styled(l, BOLD));
    }
    match &x.state {
        QState::Open => {}
        QState::Answered(a) => {
            out.push(Line::raw(""));
            out.extend(wrap("Answered: ", a, width).into_iter().map(Line::raw));
        }
        QState::Retired(a) => {
            out.push(Line::raw(""));
            out.extend(wrap("Retired: ", a, width).into_iter().map(Line::raw));
        }
    }
    if let Some(w) = &x.why {
        out.push(Line::raw(""));
        out.push(Line::styled("Why", BOLD));
        out.extend(wrap_lines(w, width).into_iter().map(Line::raw));
    }
    let pick = x.pick.as_ref().map(|(_, p)| p.as_str());
    if !x.options.is_empty() {
        out.push(Line::raw(""));
        out.push(Line::styled("Options", BOLD));
        for (i, o) in x.options.iter().enumerate() {
            let mark = if Some(o.as_str()) == pick {
                "  ← pick"
            } else {
                ""
            };
            for l in wrap(&format!("{} ", i + 1), &format!("{o}{mark}"), width) {
                out.push(Line::raw(l));
            }
        }
    }
    if let Some((sure, p)) = &x.pick {
        out.push(Line::raw(""));
        let head = format!("Pick: {p} · ");
        let pct = format!("{sure}% sure");
        if unicode_width::UnicodeWidthStr::width(head.as_str()) + pct.len() <= width {
            out.push(Line::from(vec![
                Span::raw(head),
                Span::styled(pct, sure_style(*sure)),
            ]));
        } else {
            out.extend(wrap("Pick: ", p, width).into_iter().map(Line::raw));
            out.push(Line::styled(pct, sure_style(*sure)));
        }
    }
    if x.recall_pending {
        out.push(Line::raw(""));
        let what = match &x.reply {
            None => "asked to put it to you again".to_string(),
            Some((ReplyKind::Accept, p)) => format!("you accepted the pick \"{p}\""),
            Some((ReplyKind::Choose, o)) => format!("you chose option {o}"),
            Some((ReplyKind::Reject, p)) => format!("you rejected the pick \"{p}\""),
        };
        let text = format!("Sent to the agent: {what}. It confirms with you in chat.");
        out.extend(
            wrap(&format!("{} ", glyphs::RECALL), &text, width)
                .into_iter()
                .map(Line::raw),
        );
    }
    out
}

/// The title row: id and priority on the left, how sure the pick is on the right.
fn title(x: Option<&Question>, q: QId) -> (Line<'static>, Option<Line<'static>>) {
    let Some(x) = x else {
        return (Line::styled(format!(" {q} "), BOLD), None);
    };
    let mut left = vec![Span::styled(format!(" {q}"), BOLD)];
    if let Some(p) = x.priority {
        left.push(Span::raw(" "));
        left.push(Span::styled(format!("P{p}"), priority_style(p)));
    }
    left.push(Span::raw(" "));
    let right = x.pick.as_ref().map(|(sure, _)| {
        Line::styled(
            format!(" {sure}% sure "),
            sure_style(*sure).add_modifier(Modifier::BOLD),
        )
        .right_aligned()
    });
    (Line::from(left), right)
}

/// The keys this card takes for `x`: replies only for an open question of the live plan.
pub fn footer(x: Option<&Question>, live: bool) -> String {
    let mut keys = Vec::new();
    if let Some(x) = x.filter(|x| live && x.state == QState::Open) {
        if x.pick.is_some() {
            keys.push("[y] accept".to_string());
        }
        match x.options.len() {
            0 => {}
            1 => keys.push("[1] option".to_string()),
            n => keys.push(format!("[1-{n}] option")),
        }
        if x.pick.is_some() {
            keys.push("[n] reject".to_string());
        }
        keys.push("[a] ask again".to_string());
    }
    keys.push("[Esc] back".to_string());
    keys.push("[q] quit".to_string());
    keys.join("  ")
}

fn split(area: Rect) -> (Rect, Rect) {
    let rows = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(area);
    (rows[0], rows[1])
}

fn frame() -> Block<'static> {
    Block::bordered().padding(Padding::horizontal(1))
}

/// How far the card can scroll in `area`.
pub fn max_scroll(plan: &Plan, q: QId, now: Timestamp, area: Rect) -> u16 {
    let (body, _) = split(area);
    let inner = frame().inner(body);
    lines(plan, q, now, inner.width as usize)
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16
}

pub fn render(
    f: &mut Frame,
    area: Rect,
    plan: &Plan,
    q: QId,
    now: Timestamp,
    scroll: u16,
    live: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (body, footer_row) = split(area);
    let x = plan.questions.get(&q);
    let (left, right) = title(x, q);
    let mut block = frame().title_top(left);
    if let Some(r) = right {
        block = block.title_top(r);
    }
    let inner = block.inner(body);
    f.render_widget(block, body);
    let all = lines(plan, q, now, inner.width as usize);
    let max = all.len().saturating_sub(inner.height as usize);
    let scroll = (scroll as usize).min(max) as u16;
    f.render_widget(Paragraph::new(all).scroll((scroll, 0)), inner);
    f.render_widget(
        Paragraph::new(Line::styled(
            fit(&footer(x, live), footer_row.width as usize),
            DIM,
        )),
        footer_row,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const LOG: &str = "# estado log v1\n\
2026-12-10T09:00:00+00:00 NEW_TASK 9 \"World saving\"\n\
2026-12-10T10:00:00+00:00 OPEN_QUESTION Q5 9 \"Keep old saves?\"\n\
2026-12-10T10:00:00+00:00 QUESTION_PICK Q5 90% \"migrate on load\"\n\
2026-12-10T10:00:00+00:00 QUESTION_OPTION Q5 \"migrate on load\"\n\
2026-12-10T10:00:00+00:00 QUESTION_OPTION Q5 \"drop them\"\n\
2026-12-10T10:00:00+00:00 QUESTION_WHY Q5 \"format v2 changes chunk headers\"\n\
2026-12-10T10:00:00+00:00 QUESTION_PRIORITY Q5 P1\n\
2026-12-10T10:00:00+00:00 OPEN_QUESTION Q6 \"Plain one?\"\n";

    fn now() -> Timestamp {
        "2026-12-10T10:03:00Z".parse().unwrap()
    }

    fn draw(log: &str, q: u32, live: bool) -> (Vec<String>, ratatui::buffer::Buffer) {
        let board = replay(&parse_all(log));
        let mut t = Terminal::new(TestBackend::new(80, 20)).unwrap();
        t.draw(|f| render(f, f.area(), board.current(), QId(q), now(), 0, live))
            .unwrap();
        let buf = t.backend().buffer().clone();
        (super::super::project::tests::lines(&buf), buf)
    }

    #[test]
    fn card_shows_pick_options_why_and_the_keys() {
        let (l, buf) = draw(LOG, 5, true);
        assert!(
            l[0].starts_with("┌ Q5 P1 ") && l[0].ends_with(" 90% sure ┐"),
            "{l:#?}"
        );
        let has = |s: &str| l.iter().any(|x| x.contains(s));
        assert!(has("task 9 \"World saving\" · asked 3m ago"), "{l:#?}");
        assert!(
            has("Keep old saves?") && has("format v2 changes chunk headers"),
            "{l:#?}"
        );
        assert!(
            has("1 migrate on load  ← pick") && has("2 drop them"),
            "{l:#?}"
        );
        assert!(has("Pick: migrate on load · 90% sure"), "{l:#?}");
        assert_eq!(
            l.last().unwrap(),
            "[y] accept  [1-2] option  [n] reject  [a] ask again  [Esc] back  [q] quit"
        );
        let x = unicode_width::UnicodeWidthStr::width(&l[0][..l[0].find("P1").unwrap()]);
        assert_eq!(buf[(x as u16, 0)].fg, Color::Yellow);
    }

    #[test]
    fn plain_old_or_past_questions_offer_fewer_keys() {
        let (l, _) = draw(LOG, 6, true);
        assert_eq!(l.last().unwrap(), "[a] ask again  [Esc] back  [q] quit");
        assert!(
            l[0].starts_with("┌ Q6 ") && !l[0].contains("sure"),
            "{l:#?}"
        );
        let (l, _) = draw(LOG, 5, false);
        assert_eq!(l.last().unwrap(), "[Esc] back  [q] quit");
        let (l, _) = draw(LOG, 9, true);
        assert!(
            l.iter()
                .any(|x| x.contains("Q9 is no longer in this plan.")),
            "{l:#?}"
        );
    }

    #[test]
    fn a_reply_waiting_for_the_agent_says_so() {
        let log = format!(
            "{LOG}2026-12-10T10:01:00+00:00 QUESTION_RECALLED Q5 option \"2. drop them\"\n"
        );
        let (l, _) = draw(&log, 5, true);
        let text = l.join("\n");
        assert!(
            text.contains("Sent to the agent: you chose option 2. drop them."),
            "{text}"
        );
        assert!(text.contains("It confirms with you in"), "{text}");
    }
}
