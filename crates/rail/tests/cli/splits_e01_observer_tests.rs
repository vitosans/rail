//! Independent expected states; no fixture process or timing campaign runs here.

use super::super::evidence::{Session, WriteStep, complete_event};
use super::{Cell, Color, Fault, Frame, PaintScope::FullFrame, Parser, Style};
use std::time::Duration;

#[path = "splits_e01_terminal/observer_fixtures.rs"]
mod fixtures;
use fixtures::{at, fail_private, letter, private_probe, private_scalar_record, started, written};

#[test]
fn split_pty_observer_stock_mail_glyphs_use_renderer_cell_widths() {
    let mut reset = Parser::new(6, 2).unwrap();
    reset.feed(b"\x1b[4;31mA\x1b[59mB").unwrap();
    assert_eq!(reset.frame.cells[0].style, reset.frame.cells[1].style);
    assert!(Parser::new(6, 2).unwrap().feed(b"\x1b[58;5;6m").is_err());
    use unicode_width::UnicodeWidthStr;
    // These single scalars appear in the default mail glyph table. The renderer
    // uses UnicodeWidthStr for each grapheme; stock icons do not append a VS.
    for (glyph, width) in [
        ("🔍", 2),
        ("📁", 2),
        ("📎", 2),
        ("★", 1),
        ("✉", 1),
        ("✎", 1),
        ("➤", 1),
        ("✕", 1),
        ("✓", 1),
        ("⟳", 1),
        ("⊘", 1),
    ] {
        assert_eq!(UnicodeWidthStr::width(glyph), width);
        let mut parser = Parser::new(6, 2).unwrap();
        for byte in glyph.bytes() {
            parser.feed(&[byte]).unwrap();
        }
        assert!(parser.complete());
        assert_eq!(parser.frame.cells[0].text, glyph);
        assert_eq!(parser.frame.cells[1].continuation, width == 2);
        assert_eq!(parser.frame.cursor.col, width);
        parser.frame.validate().unwrap();
    }
    for unsupported in ["🦀", "🔍\u{fe0f}", "✉\u{fe0e}", "📁\u{200d}🔍"] {
        assert!(
            Parser::new(6, 2)
                .unwrap()
                .feed(unsupported.as_bytes())
                .is_err()
        );
    }
}

#[test]
fn split_pty_observer_independent_utf8_wide_combining_and_sgr_grid() {
    let raw = "\x1b[31;44;1;4m\u{00e9}\u{754c}e\u{0301}\x1b[0m".as_bytes();
    let style = Style {
        fg: Color::Indexed(1),
        bg: Color::Indexed(4),
        flags: 9,
    };
    let mut expected = Frame::blank(8, 2).unwrap();
    for (index, text, continuation) in [
        (0, "é", false),
        (1, "界", false),
        (2, "", true),
        (3, "e\u{0301}", false),
    ] {
        expected.cells[index] = Cell {
            text: text.into(),
            continuation,
            style,
        };
    }
    expected.cursor.col = 4;
    for split in 0..=raw.len() {
        let mut parser = Parser::new(8, 2).unwrap();
        parser.feed(&raw[..split]).unwrap();
        parser.feed(&raw[split..]).unwrap();
        assert!(parser.complete(), "the full sequence must terminate");
        assert!(
            parser.frame == expected,
            "independently specified full styled grid"
        );
    }
}

#[test]
fn split_pty_observer_split_rgb_indexed_and_osc_title() {
    let raw = b"\x1b]0;synthetic title\x1b\\\x1b[38;2;1;2;3;48;5;99mX";
    let mut expected = Frame::blank(6, 2).unwrap();
    expected.pen = Style {
        fg: Color::Rgb(1, 2, 3),
        bg: Color::Indexed(99),
        flags: 0,
    };
    expected.cells[0].text = "X".into();
    expected.cells[0].style = expected.pen;
    expected.cursor.col = 1;
    for chunk_size in 1..=raw.len() {
        let mut parser = Parser::new(6, 2).unwrap();
        for chunk in raw.chunks(chunk_size) {
            parser.feed(chunk).unwrap();
        }
        assert!(
            parser.complete() && parser.frame == expected,
            "exact RGB and title handling"
        );
    }
}

#[test]
fn split_pty_observer_wide_overwrite_and_erase_clear_both_halves() {
    let mut parser = Parser::new(6, 2).unwrap();
    parser.feed("界\x1b[1;2HX".as_bytes()).unwrap();
    let mut expected = Frame::blank(6, 2).unwrap();
    expected.cells[1].text = "X".into();
    expected.cursor.col = 2;
    assert!(
        parser.frame == expected,
        "overwriting the continuation clears its lead"
    );
    parser.feed("\x1b[H界\x1b[1;2H\x1b[K".as_bytes()).unwrap();
    let mut blank = Frame::blank(6, 2).unwrap();
    blank.cursor.col = 1;
    assert!(
        parser.frame == blank,
        "erase touching either half clears the grapheme"
    );
}

#[test]
fn split_pty_observer_combining_anchor_and_right_margin() {
    let mut parser = Parser::new(2, 2).unwrap();
    parser.feed("界\u{0301}".as_bytes()).unwrap();
    assert!(parser.frame.cells[0].text == "界\u{0301}");
    assert!(parser.frame.cells[1].continuation && parser.frame.cursor.wrap_pending);
    parser.feed(b"X").unwrap();
    assert!(parser.frame.cells[2].text == "X" && parser.frame.cursor.row == 1);
    for raw in ["\u{0301}", "A\x1b[H\u{0301}", "A\u{200d}B", "👍🏽"] {
        assert!(
            Parser::new(6, 2).unwrap().feed(raw.as_bytes()).is_err(),
            "unanchored or unsupported grapheme must fail without printing it"
        );
    }
}

#[test]
fn split_pty_observer_erase_cursor_modes_and_reset() {
    let mut parser = Parser::new(6, 2).unwrap();
    parser
        .feed(b"AB\x1b[?25l\x1b[2;3H\x1b[32mC\x1b[2J\x1b[H")
        .unwrap();
    let mut expected = Frame::blank(6, 2).unwrap();
    expected.pen.fg = Color::Indexed(2);
    for cell in &mut expected.cells {
        cell.style = expected.pen;
    }
    expected.cursor.visible = false;
    assert!(
        parser.frame == expected,
        "erase uses current rendition and preserves hidden cursor"
    );
    parser.feed(b"\x1bc").unwrap();
    assert!(
        parser.frame == Frame::blank(6, 2).unwrap(),
        "reset restores the finite model"
    );
}

#[test]
fn split_pty_observer_alternate_screen_restore_and_scroll() {
    let mut parser = Parser::new(6, 2).unwrap();
    parser.feed(b"A\x1b[?1049h\x1b[2J\x1b[HB").unwrap();
    let mut expected = letter("B");
    expected.alternate = true;
    assert!(
        parser.frame == expected,
        "alternate identity is part of equality"
    );
    parser.feed(b"\x1b[?1049l").unwrap();
    assert!(parser.frame == letter("A"), "main state is restored");
    parser.feed(b"\r\nB\r\nC").unwrap();
    let mut expected = Frame::blank(6, 2).unwrap();
    expected.cells[0].text = "B".into();
    expected.cells[6].text = "C".into();
    expected.cursor.row = 1;
    expected.cursor.col = 1;
    assert!(parser.frame == expected, "full-screen linefeed scroll");
}

#[test]
fn split_pty_observer_incomplete_and_unsupported_inputs_fail_closed() {
    for raw in [b"\x1b".as_slice(), b"\x1b[31", b"\x1b]0;title", &[0xc3]] {
        let mut parser = Parser::new(6, 2).unwrap();
        parser.feed(raw).unwrap();
        assert!(
            !parser.complete(),
            "pending UTF8 or escape input is never a frame boundary"
        );
    }
    for raw in [
        b"\x1b[?999h".as_slice(),
        b"\x1b[1;2r",
        b"\x1bPimage\x1b\\",
        b"\x1b]8;;https://example.test\x07",
        &[0xff],
        b"\x1b[999999999999999C",
    ] {
        assert!(
            Parser::new(6, 2).unwrap().feed(raw).is_err(),
            "unsupported input rejected"
        );
    }
    assert!(Parser::new(0, 2).is_err() && Parser::new(241, 80).is_err());
    assert!(Parser::new(240, 81).is_err());
}

#[test]
fn split_pty_observer_exact_styles_cursor_and_screen_identity_required() {
    for variant in 0..7 {
        let mut target = letter("B");
        match variant {
            0 => target.cells[0].style.fg = Color::Indexed(1),
            1 => target.cells[0].style.bg = Color::Indexed(1),
            2 => target.cells[0].style.flags = 1,
            3 => target.cursor.col = 2,
            4 => target.cursor.visible = false,
            5 => target.alternate = true,
            _ => target.cells[1].text = "X".into(),
        }
        let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
        session.sync("synthetic-1", 0, b"A").unwrap();
        session.begin(1, letter("A"), target, 1, at(10)).unwrap();
        session.written(1, WriteStep::Written(1), at(11)).unwrap();
        assert!(
            !session
                .observe("synthetic-1", 1, 1, b"\rB", at(12), true)
                .unwrap(),
            "same text alone cannot satisfy the target"
        );
    }
}

#[test]
fn split_pty_observer_consumes_whole_available_batch_before_match() {
    let mut session = started(1);
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    assert!(
        !session
            .observe("synthetic-1", 1, 1, b"\rB\rC", at(12), true)
            .unwrap(),
        "a transient target earlier in one available batch cannot complete"
    );
    assert!(
        session
            .observe("synthetic-1", 1, 5, b"\rB", at(13), true)
            .unwrap()
    );
    let record = session.finish(Ok(()), at(14));
    assert_eq!(record["status"], "matched");
    assert_eq!(record["first_byte_ns"], 12_000_000_u64);
    assert_eq!(record["matched_ns"], 13_000_000_u64);
}

#[test]
fn split_pty_observer_pending_target_prefix_and_stale_states_reject() {
    for suffix in [b"\x1b[".as_slice(), b"\x1b]0;", &[0xc3]] {
        let mut session = started(1);
        session.written(1, WriteStep::Written(1), at(11)).unwrap();
        let mut batch = b"\rB".to_vec();
        batch.extend_from_slice(suffix);
        assert!(
            !session
                .observe("synthetic-1", 1, 1, &batch, at(12), true)
                .unwrap()
        );
    }
    let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
    session.sync("synthetic-1", 0, b"A").unwrap();
    assert!(
        session
            .begin(1, letter("A"), letter("A"), 1, at(10))
            .is_err()
    );
    let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
    session.sync("synthetic-1", 0, b"A\x1b[").unwrap();
    assert!(
        session
            .begin(1, letter("A"), letter("B"), 1, at(10))
            .is_err()
    );
    let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
    session.sync("synthetic-1", 0, b"A").unwrap();
    assert!(
        session
            .begin(1, letter("C"), letter("B"), 1, at(10))
            .is_err()
    );
}

#[test]
fn split_pty_observer_rejects_stream_offset_and_event_mixups() {
    assert!(
        written()
            .observe("synthetic-1", 1, 1, b"\rB", at(12), true)
            .unwrap()
    );
    let mut left = written();
    let mut right = Session::new("synthetic-2", 6, 2, FullFrame).unwrap();
    right.sync("synthetic-2", 0, b"A").unwrap();
    assert!(right.sync("synthetic-1", 1, b"B").is_err());
    assert!(
        left.observe("synthetic-2", 1, 1, b"\rB", at(12), true)
            .is_err()
    );
    assert_eq!(started(1).written(1, WriteStep::WouldBlock, at(12)), Ok(()));
    assert_eq!(
        started(1).written(2, WriteStep::WouldBlock, at(12)),
        Err(Fault::Identity)
    );
    assert!(
        written()
            .observe("synthetic-1", 2, 1, b"\rB", at(12), true)
            .is_err()
    );
    assert!(
        written()
            .observe("synthetic-1", 1, 0, b"\rB", at(12), true)
            .is_err()
    );
    assert!(
        started(1)
            .begin(2, letter("A"), letter("B"), 1, at(11))
            .is_err()
    );
}

#[test]
fn split_pty_observer_partial_write_must_finish_before_new_target() {
    let mut session = started(2);
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    session.written(1, WriteStep::WouldBlock, at(12)).unwrap();
    assert!(
        !session
            .observe("synthetic-1", 1, 1, b"\rB", at(13), true)
            .unwrap()
    );
    session.written(1, WriteStep::Written(1), at(14)).unwrap();
    assert!(
        !session
            .observe("synthetic-1", 1, 3, b"", at(15), true)
            .unwrap()
    );
    assert!(
        session
            .observe("synthetic-1", 1, 3, b"\x1b[1;2H", at(16), true)
            .unwrap()
    );
    let record = session.finish(Ok(()), at(17));
    assert_eq!(record["write_done_ns"], 14_000_000_u64);
}

#[test]
fn split_pty_observer_one_deadline_bounds_writes_and_observation() {
    let mut session = started(2);
    session.written(1, WriteStep::Written(1), at(2009)).unwrap();
    assert_eq!(
        session.written(1, WriteStep::WouldBlock, at(2010)),
        Err(Fault::Timeout)
    );
    let mut session = started(1);
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    assert_eq!(
        session.observe("synthetic-1", 1, 1, b"\rB", at(2010), true),
        Err(Fault::Timeout)
    );
    assert_eq!(
        started(1).observe("synthetic-1", 1, 1, b"\rB", at(12), false),
        Err(Fault::Exit)
    );
    assert!(started(1).written(1, WriteStep::Closed, at(11)).is_err());
    assert!(started(1).written(1, WriteStep::Failed, at(11)).is_err());
    assert!(
        started(1)
            .written(1, WriteStep::Written(2), at(11))
            .is_err()
    );
}

#[test]
fn split_pty_observer_event_progress_and_capacity_are_finite() {
    let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
    session.sync("synthetic-1", 0, b"A").unwrap();
    for event in 1..=220 {
        complete_event(&mut session, event);
    }
    assert!(
        session
            .begin(221, letter("A"), letter("B"), 1, at(3000))
            .is_err()
    );
    let mut session = started(1);
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    session
        .observe("synthetic-1", 1, 1, b"\rB", at(12), true)
        .unwrap();
    session.finish(Ok(()), at(13));
    assert!(
        session
            .begin(1, letter("B"), letter("A"), 1, at(20))
            .is_err()
    );
}

#[test]
fn split_pty_observer_failure_metadata_never_contains_private_states() {
    let secret = "qa-observer-private-08";
    let mut before = Frame::blank(40, 2).unwrap();
    for (index, character) in secret.chars().enumerate() {
        before.cells[index].text = character.to_string();
    }
    let mut session = Session::new("synthetic-1", 40, 2, FullFrame).unwrap();
    assert!(
        session
            .begin(1, before, Frame::blank(40, 2).unwrap(), 1, at(10))
            .is_err()
    );
    let record = session.finish(Err(Fault::State), at(11)).to_string();
    assert!(!record.contains(secret) && !record.contains("cells") && !record.contains("target"));
    assert!(
        session
            .begin(
                2,
                Frame::blank(40, 2).unwrap(),
                Frame::blank(40, 2).unwrap(),
                1,
                at(12)
            )
            .is_err(),
        "a failed stream cannot retry"
    );
}

#[test]
fn split_pty_observer_retained_private_state_failure_records_are_scalar_only() {
    let secrets = [
        "qa-observer-key-08",
        "qa-observer-body-08",
        "qa-observer-sender-08@example.test",
        "qa-observer-criterion-08",
    ];
    for secret in secrets {
        for failure in [Fault::Write, Fault::Unicode, Fault::Exit, Fault::Timeout] {
            let mut session = private_probe(secret);
            let result = fail_private(&mut session, secret.len(), failure);
            assert!(
                result.is_err(),
                "valid retained private states must reach the forced failure"
            );
            let record = session.finish(result, at(2011));
            private_scalar_record(&record, secret);
            assert!(
                session
                    .begin(2, letter("A"), letter("B"), 1, at(2020))
                    .is_err()
            );
        }
    }
}

#[test]
fn split_pty_observer_saved_cursor_pen_and_visibility_survive_alternate_screen() {
    let mut parser = Parser::new(6, 2).unwrap();
    parser
        .feed(b"\x1b[31;44;1mA\x1b[2;3H\x1b[?25l\x1b7")
        .unwrap();
    let mut expected = Frame::blank(6, 2).unwrap();
    expected.pen = Style {
        fg: Color::Indexed(1),
        bg: Color::Indexed(4),
        flags: 1,
    };
    expected.cells[0] = Cell {
        text: "A".into(),
        continuation: false,
        style: expected.pen,
    };
    expected.cursor.row = 1;
    expected.cursor.col = 2;
    expected.cursor.visible = false;
    parser
        .feed(b"\x1b[?1049h\x1b[0m\x1b[H\x1b[?25hB\x1b[?1049l")
        .unwrap();
    assert!(
        parser.frame == expected,
        "saved main state is independently specified"
    );
    parser.feed(b"\x1b[0m\x1b[H\x1b[?25h\x1b8").unwrap();
    assert!(
        parser.frame == expected,
        "explicit cursor save restores its finite rendition state"
    );
}

#[test]
fn split_pty_observer_pending_storage_raw_capacity_and_clock_regressions_fail() {
    for raw in [
        format!("\x1b[{}", "1".repeat(129)),
        format!("\x1b]0;{}", "x".repeat(257)),
        format!("A{}", "\u{0301}".repeat(9)),
    ] {
        assert!(Parser::new(6, 2).unwrap().feed(raw.as_bytes()).is_err());
    }
    let mut parser = Parser::new(1, 1).unwrap();
    parser.feed(&vec![7; super::super::MAX_OUTPUT]).unwrap();
    assert_eq!(parser.feed(b"X"), Err(Fault::Capacity));
    assert!(Parser::new(1, 1).unwrap().feed("界".as_bytes()).is_err());
    let mut session = written();
    assert_eq!(
        session.observe("synthetic-1", 1, 1, b"\rB", at(9), true),
        Err(Fault::State)
    );
    assert!(
        session
            .observe("synthetic-1", 1, 1, b"\rB", at(12), true)
            .is_err()
    );
}

#[test]
fn split_pty_observer_terminal_api_accepts_only_single_navigation_keys() {
    use super::NavigationKey;
    assert_eq!(NavigationKey::Up.bytes(), b"\x1b[A");
    assert_eq!(NavigationKey::Down.bytes(), b"\x1b[B");
    assert_eq!(NavigationKey::PageUp.bytes(), b"\x1b[5~");
    assert_eq!(NavigationKey::PageDown.bytes(), b"\x1b[6~");
    // Bind the real adapter without spawning a product in these pure regression cases.
    let _initialize = super::super::Terminal::initialize_observer;
    let _observe = super::super::Terminal::observe_key;
}

#[test]
fn split_pty_observer_file_snapshot_consumes_later_available_read() {
    use super::super::evidence::read_available;
    use std::io::Write;
    let mut capture = tempfile::tempfile().unwrap();
    let mut raw = b"A\rB".to_vec();
    raw.resize(4097, 7);
    raw.extend_from_slice(b"\rC");
    capture.write_all(&raw).unwrap();
    let mut observed = vec![b'A'];
    let first = read_available(
        &capture,
        &mut observed,
        std::time::Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    assert!(
        first.is_some() && observed == raw,
        "the adapter consumes its whole available snapshot"
    );
    let mut session = written();
    assert!(
        !session
            .observe("synthetic-1", 1, 1, &observed[1..], at(12), true)
            .unwrap(),
        "target in first file read is invalidated by the second already-available read"
    );
}

#[test]
fn split_pty_observer_metadata_reserves_samples_and_final_end() {
    use super::super::evidence::Capture;
    use serde_json::json;
    let capture = Capture::new();
    capture.observer_start(0, 120, 40, &[], FullFrame).unwrap();
    assert!(capture.observer_start(0, 120, 40, &[], FullFrame).is_err());
    let parser = Parser::new(120, 40).unwrap();
    for _ in 0..33 {
        capture.checkpoint(0, 120, 40, "setup");
    }
    for event in 1..=220 {
        capture
            .sample(
                json!({"kind":"sample","event_id":event,"status":"Timeout",
            "end":0,"cols":120,"rows":40}),
                &parser,
                &[],
            )
            .unwrap();
    }
    let records = capture.records(b"", &[]).unwrap();
    assert_eq!(
        records.len(),
        256,
        "start, observer, setup, all samples and end are counted"
    );
    assert!(
        capture
            .sample(json!({"kind":"sample"}), &parser, &[])
            .is_err()
    );
    assert!(
        capture.observer_start(0, 120, 40, &[], FullFrame).is_err(),
        "no hidden stream reset"
    );
}

#[test]
fn split_pty_observer_saved_wrap_restores_its_mode() {
    let mut parser = Parser::new(2, 2).unwrap();
    parser.feed(b"AB\x1b7\x1b[?7l\x1b8").unwrap();
    let mut expected = Frame::blank(2, 2).unwrap();
    expected.cells[0].text = "A".into();
    expected.cells[1].text = "B".into();
    expected.cursor.col = 1;
    expected.cursor.wrap_pending = true;
    assert!(parser.complete() && parser.frame.validate().is_ok());
    assert!(
        parser.frame == expected,
        "saved wrapping mode and cursor must remain consistent"
    );
}

#[test]
fn split_pty_observer_modeled_prefix_privacy_blocks_encoded_export() {
    use super::super::evidence::{Capture, check};
    use serde_json::json;
    let secrets = vec!["SECRET".to_owned()];
    let raw = b"SEC\x1b7\x1b[2;1HX\x1b8RET";
    assert!(check(raw, &secrets).is_ok());
    assert!(!super::super::screen(raw, 8, 2).contains(&secrets[0]));
    let mut parser = Parser::new(8, 2).unwrap();
    parser.feed(raw).unwrap();
    assert!(
        parser.frame.private(&secrets).is_err(),
        "the sampled finite model contains the canary"
    );
    let capture = Capture::new();
    capture
        .observer_start(0, 8, 2, &secrets, FullFrame)
        .unwrap();
    assert!(
        capture
            .sample(
                json!({"kind":"sample","event_id":1,"status":"matched",
        "end":raw.len(),"cols":8,"rows":2}),
                &parser,
                &secrets
            )
            .is_err()
    );
    let mut cleared = raw.to_vec();
    cleared.extend_from_slice(b"\x1b[2J\x1b[Hsafe");
    assert!(
        capture.records(&cleared, &secrets).is_err(),
        "failed privacy receipt cannot be erased"
    );
}

#[test]
fn split_pty_observer_export_requires_the_same_protected_set() {
    use super::super::evidence::Capture;
    use serde_json::json;
    let capture = Capture::new();
    capture.observer_start(0, 6, 2, &[], FullFrame).unwrap();
    let mut parser = Parser::new(6, 2).unwrap();
    parser.feed(b"A").unwrap();
    capture
        .sample(
            json!({"kind":"sample","event_id":1,"status":"matched",
        "end":1,"cols":6,"rows":2}),
            &parser,
            &[],
        )
        .unwrap();
    assert!(capture.records(b"A", &[]).is_ok());
    assert!(
        capture
            .records(b"A", &["new-protected-value".into()])
            .is_err()
    );
}

#[test]
fn split_pty_observer_parse_checks_deadline_between_bounded_units() {
    let mut session = written();
    let mut calls = 0;
    let raw = vec![b'\n'; 256];
    let result = session.ingest("synthetic-1", 1, 1, &raw, || {
        calls += 1;
        if calls < 3 { at(12) } else { at(2010) }
    });
    assert_eq!(result, Err(Fault::Timeout));
    assert!(session.parser.offset() > 1 && session.parser.offset() < raw.len() + 1);
    assert_eq!(session.matches(1, at(2010), true), Err(Fault::Timeout));
    let record = session.finish(result, at(2010));
    assert_eq!(record["status"], "Timeout");
    assert!(record["matched_ns"].is_null());
}

#[test]
fn split_pty_observer_drain_rechecks_growth_before_target_match() {
    use super::super::evidence::drain_available;
    let grew = std::cell::Cell::new(false);
    let raw = b"A\rB\rC";
    let mut observed = vec![b'A'];
    drain_available(
        &mut observed,
        std::time::Instant::now() + Duration::from_secs(2),
        || Ok(if grew.get() { raw.len() } else { 3 }),
        |buffer, offset| {
            buffer.copy_from_slice(&raw[offset..offset + buffer.len()]);
            grew.set(true);
            Ok(buffer.len())
        },
    )
    .unwrap();
    assert!(
        observed == raw,
        "growth during the first read is consumed before comparison"
    );
    assert!(
        !written()
            .observe("synthetic-1", 1, 1, &observed[1..], at(12), true)
            .unwrap()
    );
}

#[test]
fn split_pty_observer_partial_parser_failure_cannot_export_a_privacy_receipt() {
    use super::super::evidence::Capture;
    use serde_json::json;
    let capture = Capture::new();
    capture.observer_start(0, 6, 2, &[], FullFrame).unwrap();
    let mut session = written();
    let result = session.observe("synthetic-1", 1, 1, b"\rB\x1b[999z", at(12), true);
    assert!(result.is_err());
    let record = session.finish(Err(Fault::Unsupported), at(13));
    assert!(capture.sample(record, &session.parser, &[]).is_err());
    assert!(capture.records(b"A\rB\x1b[999z", &[]).is_err());
    assert!(
        capture
            .sample(json!({"kind":"sample","event_id":2}), &session.parser, &[])
            .is_err()
    );
}
