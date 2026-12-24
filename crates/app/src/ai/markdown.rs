//! Shows what the AI writes as markdown, without loading or running anything from it.

use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{MarkdownExtensions, TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, ElementId, HighlightStyle, ImageCacheError, ImageSource, Overflow, SharedString,
    StyleRefinement, Styled as _, px, rems,
};

use crate::theme::{overlay, palette};

/// Text from `prepare`, with selectable text. Images show as their description only, and links
/// open only when they lead to a website.
pub fn view(id: impl Into<ElementId>, text: SharedString, cx: &App) -> TextView {
    let mut scrolled = StyleRefinement::default().bg(cx.theme().group_box);
    scrolled.overflow.x = Some(Overflow::Scroll);
    let head = StyleRefinement::default()
        .bg(overlay(palette(cx).table_head))
        .text_color(cx.theme().muted_foreground);
    let mut style = TextViewStyle::default()
        .paragraph_gap(rems(0.4))
        .heading_font_size(|_, _| px(13.5))
        .inline_code(HighlightStyle {
            background_color: Some(overlay(palette(cx).code)),
            ..Default::default()
        })
        .table(scrolled)
        .table_head(head);
    style.highlight_theme = cx.theme().highlight_theme.clone();
    style.is_dark = cx.theme().is_dark();

    TextView::markdown(id, text)
        .style(style)
        .selectable(true)
        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
        .image_source(|_| blocked_image())
        .link(|link, _| is_web_link(&link.url).then(|| link.clone()))
        .on_link_click(|url, _, _, cx| {
            if is_web_link(url) {
                cx.open_url(url);
            }
        })
        // The text of a link can claim to lead somewhere else.
        .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx))
}

/// Always fails, so the image's description is drawn. Loading one would tell its server about the
/// user, and its address could carry what the AI read on the disk.
fn blocked_image() -> ImageSource {
    ImageSource::Custom(Arc::new(|_, _| {
        Some(Err(ImageCacheError::Asset("Images are not loaded".into())))
    }))
}

fn is_web_link(url: &str) -> bool {
    let starts_with = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    starts_with("https://") || starts_with("http://")
}

/// Keeps line breaks, and keeps paths such as `C:\Users\.cache` and `__pycache__` as written, which
/// markdown would change.
pub fn prepare(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    // The character and length of the fence around the code being read.
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let length = marker.map_or(0, |marker| {
            trimmed.chars().take_while(|c| *c == marker).count()
        });
        match (fence, marker) {
            (Some((open, opened)), _) => {
                if marker == Some(open) && length >= opened && trimmed.len() == length {
                    fence = None;
                }
                out.push_str(line);
            }
            (None, Some(marker)) if length >= 3 && !trimmed[length..].contains('`') => {
                fence = Some((marker, length));
                out.push_str(line);
            }
            _ if trimmed.is_empty() => {}
            // A rule.
            _ if trimmed.chars().all(|c| c == '_') => out.push_str(line),
            _ => {
                escape_line(line, &mut out);
                // A hard line break.
                out.push_str("  ");
            }
        }
        out.push('\n');
    }
    out
}

/// Escapes `line` except inside `code` and web addresses.
fn escape_line(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        escape_text(&rest[..start], out);
        rest = &rest[start..];
        let ticks = rest.chars().take_while(|c| *c == '`').count();
        let end = closing_ticks(&rest[ticks..], ticks).map_or(ticks, |end| ticks + end);
        out.push_str(&rest[..end]);
        rest = &rest[end..];
    }
    escape_text(rest, out);
}

/// Where a run of exactly `ticks` backticks ends.
fn closing_ticks(text: &str, ticks: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(start) = text[at..].find('`') {
        at += start;
        let run = text[at..].chars().take_while(|c| *c == '`').count();
        at += run;
        if run == ticks {
            return Some(at);
        }
    }
    None
}

fn escape_text(text: &str, out: &mut String) {
    for word in text.split_inclusive(char::is_whitespace) {
        let is_address = word.contains("://");
        for c in word.chars() {
            if matches!(c, '\\' | '_' | '~') && !is_address {
                out.push('\\');
            }
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_every_character() {
        for (text, prepared) in [
            ("C:\\Users\\.cache", "C:\\\\Users\\\\.cache  \n"),
            ("/a/__pycache__", "/a/\\_\\_pycache\\_\\_  \n"),
            ("~/a and ~/b", "\\~/a and \\~/b  \n"),
            ("`C:\\_x` a_b", "`C:\\_x` a\\_b  \n"),
            ("``a`_b`` c_d", "``a`_b`` c\\_d  \n"),
            ("one ` tick_s", "one ` tick\\_s  \n"),
            ("[a](https://x.y/a_b)", "[a](https://x.y/a_b)  \n"),
        ] {
            assert_eq!(prepare(text), prepared);
        }
    }

    #[test]
    fn code_blocks_and_rules_are_left_alone() {
        let code = "```sh\nrm C:\\_x\n\n~~~\n```\n";
        assert_eq!(prepare(code), code);
        assert_eq!(prepare("___"), "___\n");
        // Text after a block is escaped again.
        assert!(prepare("```\nx\n```\na_b").ends_with("```\na\\_b  \n"));
    }

    #[test]
    fn line_breaks_and_windows_line_endings_survive() {
        assert_eq!(
            prepare("one\r\ntwo\r\n\r\nthree"),
            "one  \ntwo  \n\nthree  \n"
        );
        assert_eq!(prepare(""), "");
    }

    #[test]
    fn only_web_links_open() {
        for (url, expected) in [
            ("https://example.com", true),
            ("HTTP://example.com", true),
            ("file:///etc/passwd", false),
            ("javascript:alert(1)", false),
            ("/Applications/Calculator.app", false),
            ("x-apple.systempreferences:com.apple.preference", false),
            ("", false),
        ] {
            assert_eq!(is_web_link(url), expected, "{url:?}");
        }
    }
}
