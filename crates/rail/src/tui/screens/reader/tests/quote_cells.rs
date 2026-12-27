//! A folded quote drawn beside other table cells, through the mail screen: `Enter` opens each
//! of two quotes in one row, and a link beside a folded quote is followed without opening it.

use crossterm::event::KeyCode;
use rail_core::provider::Body;
use rail_core::provider::html::html_styled;
use rail_core::store::Store;
use rail_core::sync::Batch;

use super::{BASE_MS, Fixture, all_text, cursor_to, draw, fixture, keys, press};
use crate::tui::screen::Screen;
use crate::tui::theme::Theme;

const TWO_QUOTES: &str = concat!(
    "<table><tr>",
    "<td><blockquote>a1<br>a2<br>a3<br>a4<br>a5</blockquote></td>",
    "<td><blockquote>b1<br>b2<br>b3<br>b4<br>b5<br>b6</blockquote></td>",
    "</tr></table>"
);
const LINK_BESIDE_QUOTE: &str = concat!(
    "<table><tr><td><a href=\"https://example.org\">Read</a></td>",
    "<td><blockquote>q1<br>q2<br>q3<br>q4<br>q5</blockquote></td>",
    "<td>Right cell</td></tr></table>"
);

/// The fixture with `html` as the newest message's body, opened in the reader and drawn wide
/// enough for its cells to stand side by side.
pub(super) async fn open_html(html: &'static str, hyperlinks: bool) -> Fixture {
    let mut f = fixture(hyperlinks).await;
    let paths = f.paths.clone();
    *f.fake.on_fetch.lock().unwrap() = Some(Box::new(move |ids| {
        let bodies = ids
            .iter()
            .map(|id| {
                let mut body = Body::default();
                if id == "m3" {
                    let styled = html_styled(html);
                    body.text = styled.runs.into_iter().map(|run| run.text).collect();
                    body.html = Some(html.into());
                    body.links = styled.links;
                    body.vouched_domains = vec!["example.com".into()];
                } else {
                    body.text = format!("body of {id}");
                }
                (id.clone(), body)
            })
            .collect();
        let batch = Batch {
            bodies,
            ..Batch::new(1)
        };
        let mut store = Store::open(&paths.db_file()).unwrap();
        store.apply(&batch, BASE_MS / 1000).unwrap();
    }));
    press(&mut f, KeyCode::Enter).await;
    draw(&f, 160, 40);
    f
}

#[tokio::test]
async fn enter_opens_each_of_two_quotes_that_start_in_one_row() {
    let mut f = open_html(TWO_QUOTES, false).await;
    assert!(!all_text(&f).contains("a1") && !all_text(&f).contains("b1"));
    cursor_to(&mut f, "[5 quoted lines]").await;
    press(&mut f, KeyCode::Enter).await;
    let text = all_text(&f);
    assert!(text.contains("a1") && !text.contains("b1"), "{text}");
    cursor_to(&mut f, "[6 quoted lines]").await;
    press(&mut f, KeyCode::Enter).await;
    let text = all_text(&f);
    assert!(text.contains("a1") && text.contains("b6"), "{text}");
    // Each closes again from one of its own lines.
    cursor_to(&mut f, "b3").await;
    press(&mut f, KeyCode::Enter).await;
    let text = all_text(&f);
    assert!(text.contains("a1") && !text.contains("b1"), "{text}");
}

#[tokio::test]
async fn a_link_beside_a_folded_quote_is_followed_without_opening_the_quote() {
    let mut f = open_html(LINK_BESIDE_QUOTE, true).await;
    cursor_to(&mut f, "Read[1]").await;
    let row = f.screen.reader_cursor_text().unwrap();
    assert!(row.contains("[5 quoted lines]"), "one row: {row}");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
    terminal
        .draw(|frame| f.screen.view(frame, &Theme::default()))
        .unwrap();
    let cells = terminal.backend().buffer().content().iter();
    let linked: Vec<_> = cells
        .filter(|c| c.symbol().starts_with("\u{1b}]8;;"))
        .map(|c| c.symbol().to_string())
        .collect();
    assert_eq!(
        linked,
        ["\u{1b}]8;;https://example.org/\u{1b}\\[1]\u{1b}]8;;\u{1b}\\"]
    );
    // One marker on the line: `g x` asks about that link at once, with no number prompt.
    keys(&mut f, "gx").await;
    let text = draw(&f, 160, 40);
    assert!(text.contains("Host: example.org"), "{text}");
    assert!(!text.contains("Open link number"), "{text}");
    assert!(!all_text(&f).contains("q1"), "the quote stayed folded");
}
