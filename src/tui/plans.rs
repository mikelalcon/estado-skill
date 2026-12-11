//! The past plans screen: one row per plan, Enter opens it read-only.

use jiff::tz::TimeZone;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::glyphs::fit;
use crate::replay::{Board, Plan};

const HEAD: Style = Style::new().add_modifier(Modifier::BOLD);
const DIM: Style = Style::new().fg(Color::DarkGray);

fn plan_row(p: &Plan, tz: &TimeZone) -> String {
    let (done, total) = p.counts();
    let date = p
        .started
        .map(|t| {
            t.to_zoned_datetime(tz.clone())
                .strftime("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_else(|| "-".into());
    let end = match (&p.end_reason, p.ended) {
        (Some(r), _) => r.as_str(),
        (None, Some(_)) => "ended",
        (None, None) => "current",
    };
    format!("plan {} · {date} · {done}/{total} done · {end}", p.number)
}

pub fn render_plans(f: &mut Frame, area: Rect, board: &Board, selected: usize) {
    render_plans_in(f, area, board, selected, &TimeZone::system());
}

pub(crate) fn render_plans_in(
    f: &mut Frame,
    area: Rect,
    board: &Board,
    selected: usize,
    tz: &TimeZone,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(area);
    f.render_widget(
        Paragraph::new(Line::styled("estado · past plans", HEAD)),
        rows[0],
    );
    let h = rows[1].height as usize;
    let top = (selected + 1).saturating_sub(h);
    let lines: Vec<Line> = board
        .plans
        .iter()
        .enumerate()
        .skip(top)
        .take(h)
        .map(|(i, p)| {
            let mark = if i == selected { "> " } else { "  " };
            let text = fit(&format!("{mark}{}", plan_row(p, tz)), w);
            if i == selected {
                Line::styled(text, HEAD)
            } else {
                Line::raw(text)
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), rows[1]);
    let foot = fit("[j/k] select  [Enter] open  [Esc] back  [q] quit", w);
    f.render_widget(Paragraph::new(Line::styled(foot, DIM)), rows[2]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;
    use crate::tui::project::{ProjectView, render_project};
    use crate::tui::timeline::tests::lines_of;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::collections::HashMap;

    #[test]
    fn plans_list_and_open_past_plan() {
        let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"old\"\n\
2026-12-10T15:01:00+00:00 TASK_DONE 1 \"x\"\n\
2026-12-10T15:02:00+00:00 CLEAN_TASKS \"fresh\"\n\
2026-12-10T15:03:00+00:00 NEW_TASK 2 \"new\"\n";
        let board = replay(&parse_all(log));
        let mut t = Terminal::new(TestBackend::new(80, 10)).unwrap();
        t.draw(|f| render_plans_in(f, f.area(), &board, 0, &TimeZone::UTC))
            .unwrap();
        let l = lines_of(t.backend().buffer());
        let p1 = l.iter().find(|s| s.contains("plan 1")).expect("plan 1");
        assert!(
            p1.contains("1/1 done") && p1.contains("fresh") && p1.contains("2026-12-10"),
            "{p1}"
        );
        let p2 = l.iter().find(|s| s.contains("plan 2")).expect("plan 2");
        assert!(p2.contains("current"), "{p2}");

        let delivery = HashMap::new();
        let v = ProjectView {
            name: "x",
            board: &board,
            plan: 0,
            delivery: &delivery,
            git_repo: false,
            now: "2026-12-10T16:00:00Z".parse().unwrap(),
            scrolls: [0; 4],
            focus: crate::tui::project::Pane::Tasks,
            home: None,
            selected: None,
            notice: None,
            presence: None,
            pending_only: false,
            recent: 0,
        };
        t.draw(|f| render_project(f, f.area(), &v)).unwrap();
        let l = lines_of(t.backend().buffer());
        assert!(l.iter().any(|s| s.contains("old")), "{l:#?}");
        assert!(!l.iter().any(|s| s.contains("new")), "{l:#?}");
    }
}
