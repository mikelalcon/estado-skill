//! The timeline screen: every event of one plan, newest first.

use jiff::tz::TimeZone;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::colors::{event_color, styled};
use super::glyphs::fit;
use crate::replay::{Plan, TimelineItem};
use crate::status::describe;

const HEAD: Style = Style::new().add_modifier(Modifier::BOLD);
const DIM: Style = Style::new().fg(Color::DarkGray);

fn item_line(it: &TimelineItem, tz: &TimeZone, width: usize) -> Line<'static> {
    let Some(ev) = &it.event else {
        return Line::raw(fit(&it.raw, width));
    };
    let desc = describe(ev);
    let Some(at) = it.at else {
        return Line::raw(fit(&desc, width));
    };
    let z = at.to_zoned_datetime(tz.clone());
    if it.reconstructed {
        let text = format!("{}  {desc} (reconstructed)", z.strftime("%m-%d %H:%M"));
        Line::styled(fit(&text, width), DIM)
    } else {
        let time = z.strftime("%H:%M").to_string();
        let name = Style::new().fg(event_color(ev).unwrap_or(Color::Reset));
        let text = fit(&format!("{time}  {desc}"), width);
        // `describe` starts with the event name.
        let name_len = if desc.starts_with(ev.name()) {
            ev.name().len()
        } else {
            0
        };
        styled(
            text,
            &[(time.len() + 2, DIM), (name_len, name)],
            Style::new(),
        )
    }
}

fn lines(plan: &Plan, tz: &TimeZone, width: usize) -> Vec<Line<'static>> {
    plan.timeline
        .iter()
        .rev()
        .map(|it| item_line(it, tz, width))
        .collect()
}

fn body_height(area: Rect) -> u16 {
    area.height.saturating_sub(2)
}

/// How far the timeline can scroll in `area`.
pub fn max_scroll(plan: &Plan, area: Rect) -> u16 {
    plan.timeline
        .len()
        .saturating_sub(body_height(area) as usize)
        .min(u16::MAX as usize) as u16
}

pub fn render_timeline(f: &mut Frame, area: Rect, plan: &Plan, scroll: u16) {
    render_timeline_in(f, area, plan, scroll, &TimeZone::system());
}

pub(crate) fn render_timeline_in(
    f: &mut Frame,
    area: Rect,
    plan: &Plan,
    scroll: u16,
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
    let head = fit(&format!("estado · plan {} timeline", plan.number), w);
    f.render_widget(Paragraph::new(Line::styled(head, HEAD)), rows[0]);
    let scroll = scroll.min(max_scroll(plan, area));
    f.render_widget(
        Paragraph::new(lines(plan, tz, w)).scroll((scroll, 0)),
        rows[1],
    );
    let foot = fit("[j/k] scroll  [Esc] back  [q] quit", w);
    f.render_widget(Paragraph::new(Line::styled(foot, DIM)), rows[2]);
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

    pub(crate) fn lines_of(buf: &Buffer) -> Vec<String> {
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

    fn draw_buf(log: &str) -> Buffer {
        let board = replay(&parse_all(log));
        let mut t = Terminal::new(TestBackend::new(80, 12)).unwrap();
        t.draw(|f| render_timeline_in(f, f.area(), board.current(), 0, &TimeZone::UTC))
            .unwrap();
        t.backend().buffer().clone()
    }

    fn draw(log: &str) -> Vec<String> {
        lines_of(&draw_buf(log))
    }

    /// The foreground color of the first cell of `needle` on the line that contains it.
    pub(crate) fn fg_at(buf: &Buffer, needle: &str) -> Color {
        let l = lines_of(buf);
        let y = l
            .iter()
            .position(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in {l:#?}"));
        let x = l[y][..l[y].find(needle).unwrap()].width();
        buf[(x as u16, y as u16)].fg
    }

    #[test]
    fn timeline_colors_event_names_by_kind() {
        let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"a\"\n\
2026-12-10T15:01:00+00:00 TASK_STARTED 1\n\
2026-12-10T15:02:00+00:00 TASK_STALLED 1 \"stuck\"\n\
2026-12-10T15:03:00+00:00 OPEN_QUESTION Q1 1 \"why?\"\n\
2026-12-10T15:04:00+00:00 DECISION D1 1 \"pick a\"\n\
2026-12-10T15:05:00+00:00 TASK_DONE 1 \"ok\"\n\
2026-12-10T15:06:00+00:00 TASK_COMMITTED 1 abc1234\n\
2026-12-10T15:07:00+00:00 NEW_TASK 2 \"b\"\n\
2026-12-10T15:08:00+00:00 TASK_FAILED 2 \"broke\"\n";
        let b = draw_buf(log);
        assert_eq!(fg_at(&b, "15:05"), Color::DarkGray, "time is dim");
        assert_eq!(fg_at(&b, "TASK_DONE"), Color::Green);
        assert_eq!(fg_at(&b, "TASK_FAILED"), Color::Red);
        assert_eq!(fg_at(&b, "TASK_STALLED"), Color::Yellow);
        assert_eq!(fg_at(&b, "TASK_START"), Color::Cyan);
        assert_eq!(fg_at(&b, "OPEN_QUESTION"), Color::Magenta);
        assert_eq!(fg_at(&b, "DECISION"), Color::LightMagenta);
        assert_eq!(fg_at(&b, "TASK_COMMITTED"), Color::LightBlue);
        assert_eq!(
            fg_at(&b, "NEW_TASK 2"),
            Color::Reset,
            "new task keeps the default"
        );
        assert_eq!(
            fg_at(&b, "\"ok\""),
            Color::Reset,
            "arguments keep the default"
        );
    }

    fn find<'a>(l: &'a [String], needle: &str) -> &'a String {
        l.iter()
            .find(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in {l:#?}"))
    }

    #[test]
    fn timeline_marks_reconstructed_items() {
        let log = "# estado log v1\n\
2026-12-10T08:00:00+00:00 BACKFILL_START \"import\"\n\
2026-12-01T09:00:00+00:00 NEW_TASK 1 \"old\"\n\
2026-12-10T08:00:01+00:00 BACKFILL_END 1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 2 \"new\"\n";
        let l = draw(log);
        let old = find(&l, "\"old\"");
        assert!(
            old.contains("12-01 09:00") && old.contains("(reconstructed)"),
            "{old}"
        );
        let new = find(&l, "\"new\"");
        assert!(
            !new.contains("(reconstructed)") && new.contains("15:00"),
            "{new}"
        );
        assert!(!new.contains("12-10"), "{new}");
    }

    #[test]
    fn timeline_newest_first_with_raw_lines() {
        let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"a\"\n\
2026-12-10T15:01:00+00:00 FOO 1\n\
2026-12-10T15:02:00+00:00 TASK_DONE 1 \"ok\"\n";
        let l = draw(log);
        assert!(
            l[1].contains("15:02") && l[1].contains("TASK_DONE 1 \"ok\""),
            "{l:#?}"
        );
        find(&l, "FOO 1");
        let pos = |n: &str| l.iter().position(|s| s.contains(n)).unwrap();
        assert!(
            pos("TASK_DONE 1") < pos("FOO 1") && pos("FOO 1") < pos("\"a\""),
            "{l:#?}"
        );
    }
}
