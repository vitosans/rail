//! What a physical key is expected to repaint in each PTY scenario.

use super::Frame;

#[derive(Clone, Copy)]
pub enum PaintScope {
    FullFrame,
    InboxList,
}

impl PaintScope {
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::FullFrame => "first observed complete expected state",
            Self::InboxList => "first observed complete expected inbox list",
        }
    }

    pub fn matches(self, actual: &Frame, expected: &Frame) -> bool {
        match self {
            Self::FullFrame => actual == expected,
            Self::InboxList => inbox_matches(actual, expected),
        }
    }
}

// In the unboxed inbox the header and footer each occupy one row. The sidebar
// divider belongs to the comparison so a shifted, missing or overlaid list fails.
fn inbox_matches(actual: &Frame, expected: &Frame) -> bool {
    if (actual.cols, actual.rows) != (expected.cols, expected.rows)
        || expected.rows < 3
        || expected.cols < 3
        || actual.cells.len() != expected.cells.len()
        || !expected.alternate
        || !actual.alternate
        || actual.autowrap != expected.autowrap
        || actual.cursor.visible != expected.cursor.visible
        || (expected.cursor.visible && actual.cursor != expected.cursor)
    {
        return false;
    }
    let expected_rows = expected.cells.chunks_exact(expected.cols);
    let Some(divider) = expected_rows
        .clone()
        .nth(1)
        .and_then(|row| row.iter().position(|cell| cell.text == "│"))
        .filter(|&col| col > 0 && col + 1 < expected.cols)
    else {
        return false;
    };
    actual
        .cells
        .chunks_exact(actual.cols)
        .zip(expected_rows)
        .skip(1)
        .take(expected.rows - 2)
        .all(|(row, want)| want[divider].text == "│" && row[divider..] == want[divider..])
}

#[cfg(test)]
mod tests {
    use super::super::super::evidence::{Session, WriteStep};
    use super::super::Parser;
    use super::PaintScope;
    use std::time::Duration;

    #[test]
    fn split_pty_inbox_navigation_requires_the_complete_repaint_during_background_updates() {
        let initial = "\x1b[?1049h\x1b[?25l\x1b[2;4H│\x1b[46mAA\x1b[0m\x1b[3;4H│BB\x1b[4;4H│";
        let clear_top = b"\x1b[2;5HAA";
        let select_bottom = b"\x1b[3;5H\x1b[46mBB\x1b[0m";
        let mut calibration = Parser::new(16, 5).unwrap();
        calibration.feed(initial.as_bytes()).unwrap();
        let top = calibration.frame.clone();
        calibration.feed(clear_top).unwrap();
        calibration.feed(select_bottom).unwrap();
        let bottom = calibration.frame;

        let mut session = Session::new("mixed", 16, 5, PaintScope::InboxList).unwrap();
        session.sync("mixed", 0, initial.as_bytes()).unwrap();
        session
            .sync("mixed", session.offset, b"\x1b[2;1H3")
            .unwrap();
        assert!(!PaintScope::FullFrame.matches(&session.parser.frame, &top));
        let at = Duration::from_millis;
        session.begin(1, top, bottom, 3, at(10)).unwrap();
        session.written(1, WriteStep::Written(3), at(11)).unwrap();
        // The count changed before the key. The status and hidden cursor move after it.
        for (bytes, time) in [(&b"\x1b[5;1Hsync"[..], 12), (clear_top.as_slice(), 13)] {
            assert!(
                !session
                    .observe("mixed", 1, session.offset, bytes, at(time), true)
                    .unwrap()
            );
        }
        let output = [select_bottom.as_slice(), b"\x1b[5;1Hdone"].concat();
        assert!(
            session
                .observe("mixed", 1, session.offset, &output, at(14), true)
                .unwrap()
        );
    }

    #[test]
    fn split_pty_inbox_navigation_rejects_a_changed_row_divider_mode_or_visible_cursor() {
        let initial = "\x1b[?1049h\x1b[?25l\x1b[2;4H│one\x1b[3;4H│two";
        let mut parser = Parser::new(12, 4).unwrap();
        parser.feed(initial.as_bytes()).unwrap();
        let expected = parser.frame;
        for change in [
            &b"\x1b[3;7HX"[..],
            b"\x1b[3;5H\x1b[1mtwo",
            b"\x1b[3;4H ",
            b"\x1b[?25h",
            b"\x1b[?1049l",
        ] {
            let mut actual = Parser::new(12, 4).unwrap();
            actual.feed(initial.as_bytes()).unwrap();
            actual.feed(change).unwrap();
            assert!(!PaintScope::InboxList.matches(&actual.frame, &expected));
        }
    }
}
