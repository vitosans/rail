//! The rich reader's text from a browser's tree (`html_styled`): hidden text in badly nested
//! HTML, the fall-back to plain, the caps, and that the plain scan still writes what it wrote.

use super::html::html_render;

/// Pieces of markup that, joined at random, reach most of both readers' rules.
const PARTS: &[&str] = &[
    "<table>",
    "<tr>",
    "<td hidden>",
    "<td bgcolor=red>",
    "</td>",
    "</table>",
    "<b hidden>",
    "</b>",
    "<i>",
    "<p>",
    "</p>",
    "<div style='display:none'>",
    "</div>",
    "<span>",
    "</span>",
    "<a href=https://e.com>",
    "<a href='https://e.com/b?x=1&amp;y=2'>",
    "</a>",
    "<svg>",
    "</svg>",
    "<math><mi>",
    "<select>",
    "<option>",
    "<search>",
    "</search>",
    "<template>",
    "</template>",
    "<textarea>",
    "</textarea>",
    "<head>",
    "<title>",
    "<script>",
    "</script>",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "<body hidden>",
    "<frameset>",
    "<img src=cid:a>",
    "<br>",
    "<blockquote>",
    "</",
    "<",
    ">",
    "\"",
    "'",
    "=",
    "&amp",
    "&amp;",
    "&#0;",
    "&zwnj;",
    "&nbsp;",
    "\0",
    "\r",
    "\n",
    " ",
    "x",
    "é",
    "<plaintext>",
    "<nobr>",
    "</html>",
    "<caption>",
    "<li>",
    "<dd>",
    "<h1>",
    "</h2>",
    "<button>",
    "<style>",
    "</style>",
];

/// `count` documents of up to 23 `PARTS` each, the same ones on every run.
fn fragments(count: usize) -> impl Iterator<Item = String> {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    (0..count).map(move |_| {
        (0..next() % 24)
            .map(|_| PARTS[next() % PARTS.len()])
            .collect()
    })
}

/// R10: the text and links Rail stores for an HTML body are byte for byte what the scanner
/// wrote before rich mode left it. The number was taken from that scanner on these documents.
#[test]
fn the_plain_scan_writes_what_it_wrote_before_rich_mode_left_it() {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for &b in bytes.iter().chain(&[0xff]) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for html in fragments(5000) {
        let rendered = html_render(&html);
        add(rendered.text.as_bytes());
        rendered.links.iter().for_each(|link| add(link.as_bytes()));
    }
    assert_eq!(hash, 3_371_948_122_144_725_190, "the plain scan changed");
}
