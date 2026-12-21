// SPDX-License-Identifier: GPL-3.0-or-later

//! The text of a notification, made safe to show. A body may hold `<b>`,
//! `<i>`, `<u>` and the five XML entities; anything else is shown as the
//! characters it is.

pub const MAX_TITLE_LENGTH: usize = 150;
pub const MAX_BODY_LENGTH: usize = 850;

const ENTITIES: [&str; 5] = ["amp;", "quot;", "apos;", "lt;", "gt;"];
const TAGS: [&str; 6] = ["b>", "i>", "u>", "/b>", "/i>", "/u>"];

/// Escapes every character markup gives a meaning to.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\'' => escaped.push_str("&apos;"),
            '"' => escaped.push_str("&quot;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Whether the `<b>`, `<i>` and `<u>` tags of `text` open and close in
/// order: what Pango would accept.
fn well_formed(text: &str) -> bool {
    let mut open = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(tag) = TAGS.iter().find(|tag| rest.starts_with(**tag)) else {
            return false;
        };
        match tag.strip_prefix('/') {
            Some(name) => {
                if open.pop() != Some(name) {
                    return false;
                }
            }
            None => open.push(*tag),
        }
        rest = &rest[tag.len()..];
    }
    open.is_empty()
}

/// `text` as [`fix`] reads it: the tags and entities it knows, and single
/// characters.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let after = &rest[first.len_utf8()..];
        let known: &[&str] = match first {
            '&' => &ENTITIES,
            '<' => &TAGS,
            _ => &[],
        };
        let name = known
            .iter()
            .find(|known| after.starts_with(**known))
            .map_or(0, |known| known.len());
        let (piece, next) = rest.split_at(first.len_utf8() + name);
        rest = next;
        Some(piece)
    })
}

/// Pango markup that shows `text`: with its `<b>`, `<i>`, `<u>` and
/// entities kept if `allow_markup` and they are well formed, and as plain
/// characters otherwise.
pub fn fix(text: &str, allow_markup: bool) -> String {
    if allow_markup {
        let fixed: String = pieces(text)
            .map(|piece| match piece {
                "&" => "&amp;",
                "<" => "&lt;",
                piece => piece,
            })
            .collect();
        if well_formed(&fixed) {
            return fixed;
        }
    }
    escape(text)
}

/// The tags open after `piece`, given those open before it; `None` once one
/// closes out of order, as [`fix`] then shows the markup as typed.
fn open_after<'a>(open: Option<Vec<&'a str>>, piece: &'a str) -> Option<Vec<&'a str>> {
    let mut open = open?;
    match piece.strip_prefix('<') {
        None | Some("") => {}
        Some(tag) => match tag.strip_prefix('/') {
            Some(name) => {
                if open.pop() != Some(name) {
                    return None;
                }
            }
            None => open.push(tag),
        },
    }
    Some(open)
}

/// At most `limit` characters of a body: cut between the pieces [`fix`]
/// reads, with the tags left open closed, so that it shows as the start of
/// the whole.
pub fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut kept = String::new();
    let mut length = 0;
    let mut open = Some(Vec::new());
    for piece in pieces(text) {
        let next = open_after(open.clone(), piece);
        let size = piece.chars().count();
        let closing = next.as_ref().map_or(0, |tags| tags.len() * "</b>".len());
        if length + size + closing > limit {
            break;
        }
        kept.push_str(piece);
        length += size;
        open = next;
    }
    for name in open.into_iter().flatten().rev() {
        kept.push_str("</");
        kept.push_str(name);
    }
    kept
}

/// `text` on one line.
fn one_line(text: impl Iterator<Item = char>) -> String {
    text
        // Pango starts a new line at each of these.
        .map(|character| match character {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => ' ',
            other => other,
        })
        .collect()
}

/// A notification's title as markup.
pub fn title(text: &str) -> String {
    escape(&one_line(text.chars().take(MAX_TITLE_LENGTH)))
}

/// A notification's body as markup.
pub fn body(text: &str) -> String {
    fix(&one_line(shorten(text, MAX_BODY_LENGTH).chars()), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_markup_is_kept() {
        assert_eq!(
            fix("<b>Bold</b> and <i>it</i>", true),
            "<b>Bold</b> and <i>it</i>"
        );
        assert_eq!(fix("a &amp; b &lt;c&gt;", true), "a &amp; b &lt;c&gt;");
        assert_eq!(fix("<u><b>both</b></u>", true), "<u><b>both</b></u>");
    }

    #[test]
    fn anything_else_is_shown_as_typed() {
        assert_eq!(fix("Tom & Jerry", true), "Tom &amp; Jerry");
        assert_eq!(fix("1 < 2", true), "1 &lt; 2");
        assert_eq!(
            fix("<a href=\"x\">link</a>", true),
            "&lt;a href=\"x\">link&lt;/a>"
        );
        assert_eq!(fix("&nbsp;", true), "&amp;nbsp;");
        assert_eq!(fix("<b>Bold</b>", false), "&lt;b&gt;Bold&lt;/b&gt;");
    }

    #[test]
    fn broken_markup_is_escaped_whole() {
        assert_eq!(fix("<b>never closed", true), "&lt;b&gt;never closed");
        assert_eq!(
            fix("<b><i>crossed</b></i>", true),
            escape("<b><i>crossed</b></i>")
        );
        assert_eq!(fix("closed</b>", true), "closed&lt;/b&gt;");
    }

    #[test]
    fn a_short_body_is_not_cut() {
        assert_eq!(shorten("<b>never closed", 15), "<b>never closed");
    }

    #[test]
    fn a_long_body_is_cut_between_characters() {
        let text = "é".repeat(2000);
        assert_eq!(shorten(&text, 850), "é".repeat(850));
        // What the list shows is the same as before.
        let text = format!("<b>Hi</b> {}", "x".repeat(1000));
        assert_eq!(body(&shorten(&text, MAX_BODY_LENGTH)), body(&text));
    }

    #[test]
    fn a_body_too_long_to_show_keeps_its_markup() {
        let text = format!("{}<b>bold</b>", "x".repeat(MAX_BODY_LENGTH - 10));
        let kept = format!("{}<b>bol</b>", "x".repeat(MAX_BODY_LENGTH - 10));
        assert_eq!(body(&text), kept);
    }

    #[test]
    fn a_cut_keeps_entities_whole() {
        let text = format!("{}&amp;{}", "a".repeat(8), "b".repeat(10));
        assert_eq!(shorten(&text, 10), "a".repeat(8));
        // Not one `fix` knows: a character like any other.
        let text = format!("{}&nbsp;", "a".repeat(8));
        assert_eq!(shorten(&text, 10), "aaaaaaaa&n");
    }

    #[test]
    fn a_cut_keeps_tags_whole_and_closes_them() {
        let text = format!("{}<b>bold <i>both</i></b>", "a".repeat(8));
        let cut = shorten(&text, 20);
        assert_eq!(cut, "aaaaaaaa<b>bold </b>");
        assert_eq!(fix(&cut, true), cut);
        assert_eq!(shorten(&text, 27), "aaaaaaaa<b>bold <i></i></b>");
        // A tag goes in only with room to close it.
        assert_eq!(shorten(&text, 14), "aaaaaaaa");
    }

    #[test]
    fn broken_markup_is_cut_as_typed() {
        // `fix` shows it as typed, so nothing is closed for it.
        let text = format!("</i><b>{}", "x".repeat(20));
        assert_eq!(shorten(&text, 10), "</i><b>xxx");
    }

    #[test]
    fn titles_and_bodies_are_one_trimmed_line() {
        assert_eq!(title("Two\nlines <b>"), "Two lines &lt;b&gt;");
        assert_eq!(body("Two\n<b>lines</b>"), "Two <b>lines</b>");
        assert_eq!(title("a\r\nb\u{2028}c\u{2029}d"), "a  b c d");
        assert_eq!(title(&"x".repeat(400)).len(), MAX_TITLE_LENGTH);
        assert_eq!(body(&"é".repeat(2000)).chars().count(), MAX_BODY_LENGTH);
    }
}
