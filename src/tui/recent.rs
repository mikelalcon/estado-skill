//! The recent events panel under the task list: the plan's latest events, newest first,
//! in the same plain words as the task card's history.

use ratatui::style::{Color, Style};
use ratatui::text::Line;

use super::card::{event_task, phrase};
use super::colors::{event_color, styled};
use super::glyphs::{ago, fit};
use crate::replay::Plan;

const DIM: Style = Style::new().fg(Color::DarkGray);

/// Up to `n` lines for the plan's latest events, newest first, each cut to `width` and
/// paired with the event's index in `plan.timeline`: `<age>  [<task id>  ]<what happened>`.
/// Events with no plain words (sessions, backfill markers) are skipped.
pub fn lines(
    plan: &Plan,
    now: jiff::Timestamp,
    n: usize,
    width: usize,
) -> Vec<(usize, Line<'static>)> {
    plan.timeline
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(i, it)| {
            let ev = it.event.as_ref()?;
            let mut words = phrase(ev)?;
            if it.reconstructed {
                words.push_str(" (reconstructed)");
            }
            let age = it.at.map_or("--".to_string(), |t| ago(t, now));
            let age = format!("{age:>7}  ");
            let id = event_task(ev).map_or(String::new(), |id| format!("{id}  "));
            let text = fit(&format!("{age}{id}{words}"), width);
            // Reconstructed lines are dim, as on the timeline.
            let color = if it.reconstructed {
                DIM
            } else {
                Style::new().fg(event_color(ev).unwrap_or(Color::Reset))
            };
            Some((
                i,
                styled(text, &[(age.len(), DIM), (id.len(), Style::new())], color),
            ))
        })
        .take(n)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::parse_all;
    use crate::replay::replay;

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn at(s: &str) -> jiff::Timestamp {
        s.parse().unwrap()
    }

    const LOG: &str = "# estado log v1\n\
2026-12-10T12:00:00+00:00 SESSION claude abc\n\
2026-12-10T12:00:01+00:00 NEW_TASK 1 \"alpha\"\n\
2026-12-10T12:05:00+00:00 TASK_STARTED 1\n\
2026-12-10T13:00:00+00:00 OPEN_QUESTION Q1 1 \"which way?\"\n\
2026-12-10T13:30:00+00:00 QUESTION_ANSWERED Q1 \"left\"\n\
2026-12-10T14:00:00+00:00 DETAIL_ON\n\
2026-12-10T14:58:00+00:00 TASK_PROGRESS 1 40% \"halfway\"\n\
2026-12-10T15:00:00+00:00 TASK_DONE 1 \"shipped\"\n";

    #[test]
    fn newest_first_in_plain_words_with_ages_and_ids() {
        let board = replay(&parse_all(LOG));
        let l = lines(board.current(), at("2026-12-10T15:00:30Z"), 10, 80);
        let t: Vec<String> = l.iter().map(|(_, l)| text(l)).collect();
        assert_eq!(
            t,
            [
                "    now  1  done: shipped",
                " 2m ago  1  progress 40%: halfway",
                " 1h ago  detail mode on",
                " 1h ago  Q1 answered: left",
                " 2h ago  1  asked Q1: which way?",
                " 2h ago  1  started",
                " 3h ago  1  created",
            ],
            "the SESSION line has no plain words and is skipped"
        );
    }

    #[test]
    fn takes_only_n_and_cuts_to_width() {
        let board = replay(&parse_all(LOG));
        let l = lines(board.current(), at("2026-12-10T15:00:30Z"), 2, 20);
        let t: Vec<String> = l.iter().map(|(_, l)| text(l)).collect();
        assert_eq!(t, ["    now  1  done: s…", " 2m ago  1  progres…"]);
        assert!(lines(board.current(), at("2026-12-10T15:00:30Z"), 0, 80).is_empty());
    }

    #[test]
    fn age_is_dim_and_words_take_the_event_color() {
        let board = replay(&parse_all(LOG));
        let l = lines(board.current(), at("2026-12-10T15:00:30Z"), 1, 80);
        assert_eq!(l[0].0, 7, "the TASK_DONE line's index in the timeline");
        let spans = &l[0].1.spans;
        assert_eq!(spans[0].content, "    now  ");
        assert_eq!(spans[0].style.fg, Some(Color::DarkGray));
        assert_eq!(spans[1].content, "1  ");
        assert_eq!(spans[2].content, "done: shipped");
        assert_eq!(spans[2].style.fg, Some(Color::Green));
    }

    #[test]
    fn reconstructed_events_say_so() {
        let log = "# estado log v1\n\
2026-12-10T08:00:00+00:00 BACKFILL_START \"import\"\n\
2026-12-01T09:00:00+00:00 NEW_TASK 1 \"old\"\n\
2026-12-10T08:00:01+00:00 BACKFILL_END 1\n";
        let board = replay(&parse_all(log));
        let l = lines(board.current(), at("2026-12-10T09:00:00Z"), 10, 80);
        let t: Vec<String> = l.iter().map(|(_, l)| text(l)).collect();
        assert_eq!(t, [" 9d ago  1  created (reconstructed)"]);
        let last = l[0].1.spans.last().unwrap();
        assert_eq!(
            last.style.fg,
            Some(Color::DarkGray),
            "reconstructed words are dim"
        );
    }
}
