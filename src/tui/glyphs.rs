//! Every icon the viewer uses. Non-viewer output must never contain any of them.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::replay::Status;

pub const GLYPHS: &[&str] = &[
    "⬜", "🔄", "⏳", "✅", "❌", "🚫", "❓", "💾", "🌐", "🔀", "❗", "▶", "💬", "🐢", "📌",
];

/// A recalled question the agent has not been given yet.
pub const RECALL: &str = "💬";

/// A slow reason on a progress line.
pub const SLOW: &str = "🐢";

/// A decision.
pub const DECISION: &str = "📌";

pub fn status(s: Status) -> &'static str {
    match s {
        Status::Defined => "⬜",
        Status::InProgress => "🔄",
        Status::Stalled => "⏳",
        Status::Done => "✅",
        Status::Failed => "❌",
        Status::Cancelled => "🚫",
    }
}

/// `▓` for the done share of `width` cells, `░` for the rest.
pub fn bar(done: usize, total: usize, width: u16) -> String {
    let width = width as usize;
    let filled = (done.min(total) * width).checked_div(total).unwrap_or(0);
    "▓".repeat(filled) + &"░".repeat(width - filled)
}

/// `now`, `3m ago`, `1h ago`, `3d ago`.
pub fn ago(from: jiff::Timestamp, now: jiff::Timestamp) -> String {
    let secs = now.as_second() - from.as_second();
    match secs {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// Control characters (decoded `\n`, `\t`, ...) would break the layout: spaces.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Cut to `width` terminal cells; a cut string ends with `…`.
/// Control characters become spaces first.
pub fn fit(s: &str, width: usize) -> String {
    let s = &clean(s);
    if s.width() <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_ago_fit() {
        assert_eq!(bar(1, 4, 8), "▓▓░░░░░░");
        assert_eq!(bar(0, 0, 4), "░░░░");
        let t = |s: i64| jiff::Timestamp::from_second(s).unwrap();
        assert_eq!(ago(t(100), t(130)), "now");
        assert_eq!(ago(t(0), t(180)), "3m ago");
        assert_eq!(ago(t(0), t(3600)), "1h ago");
        assert_eq!(ago(t(0), t(3 * 86_400)), "3d ago");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abc", 4), "abc");
        assert_eq!(fit("✅✅✅", 4), "✅…");
        assert_eq!(fit("abc", 0), "");
        assert_eq!(fit("a\tb\nc\u{1b}d", 20), "a b c d");
    }

    #[test]
    fn every_glyph_is_double_width() {
        for g in GLYPHS.iter().filter(|g| **g != "▶") {
            assert_eq!(g.width(), 2, "{g}");
        }
    }
}
