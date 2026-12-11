//! Colors by event kind, shared by the timeline and the recent events panel. They match the
//! task card's state colors where the two overlap.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::event::Event;

/// The color for an event of this kind; `None` keeps the terminal's default.
pub fn event_color(ev: &Event) -> Option<Color> {
    use Event::*;
    Some(match ev {
        NewTask { .. } | Rename { .. } | Described { .. } | Context { .. } | About { .. } => {
            return None;
        }
        Start { .. } | Progress { .. } | Resume { .. } => Color::Cyan,
        Done { .. } => Color::Green,
        Stall { .. } => Color::Yellow,
        Fail { .. } => Color::Red,
        Cancel { .. } | Delete { .. } | Clean { .. } => Color::DarkGray,
        Ask { .. }
        | Answer { .. }
        | Retire { .. }
        | Recalled { .. }
        | Delivered { .. }
        | Pick { .. }
        | QOption { .. }
        | Why { .. }
        | Priority { .. } => Color::Magenta,
        Decide { .. } => Color::LightMagenta,
        Committed { .. } | NoCommit { .. } | Pushed { .. } | Pr { .. } => Color::LightBlue,
        Session { .. }
        | DetailOn { .. }
        | DetailOff { .. }
        | BackfillStart { .. }
        | BackfillEnd { .. } => Color::DarkGray,
    })
}

/// `text` as one line whose first parts get their own style: each `(bytes, style)` takes
/// the next `bytes` of the text, the remainder gets `rest`. A part cut short by `fit` simply
/// ends early.
pub fn styled(text: String, parts: &[(usize, Style)], rest: Style) -> Line<'static> {
    let mut spans = Vec::new();
    let mut at = 0;
    for &(len, style) in parts {
        let mut end = (at + len).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end > at {
            spans.push(Span::styled(text[at..end].to_string(), style));
        }
        at = end;
    }
    if at < text.len() {
        spans.push(Span::styled(text[at..].to_string(), rest));
    }
    Line::from(spans)
}
