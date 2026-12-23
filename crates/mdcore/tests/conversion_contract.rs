//! Check the shared HTML sanitizer and Markdown parser after dependency updates.
use mdcore::{convert, Format};

#[test]
fn formatted_unicode_text_survives_html_markdown_round_trip() {
    let input = "<p>Résumé <strong>R&amp;D</strong> — 東京</p>";
    let markdown = convert(input, Format::Html, Format::Markdown).unwrap();
    assert_eq!(markdown.trim(), r"Résumé **R\&D** — 東京");
    let html = convert(&markdown, Format::Markdown, Format::Html).unwrap();
    assert_eq!(html.trim(), input);
}
