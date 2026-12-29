use gpui::{
    Div, Font, FontFallbacks, FontFeatures, FontWeight, SharedString, Styled, div, font,
    prelude::*, px,
};
use std::sync::LazyLock;

fn stack(primary: &'static str, fallbacks: &[&str]) -> Font {
    Font {
        features: FontFeatures(vec![("tnum".into(), 1)].into()),
        fallbacks: Some(FontFallbacks::from_fonts(
            fallbacks.iter().map(ToString::to_string).collect(),
        )),
        ..font(primary)
    }
}

static SANS: LazyLock<Font> = LazyLock::new(|| {
    stack(
        "Segoe UI Variable Text",
        &["Microsoft YaHei UI", "Noto Sans SC", "Segoe UI"],
    )
});
static SERIF: LazyLock<Font> = LazyLock::new(|| {
    stack(
        "Georgia",
        &["Noto Serif SC", "Source Han Serif SC", "SimSun"],
    )
});
static MONO: LazyLock<Font> =
    LazyLock::new(|| stack("Consolas", &["Cascadia Mono", "Microsoft YaHei UI"]));

pub(crate) fn mono() -> Font {
    MONO.clone()
}
pub(crate) fn ui() -> Font {
    SANS.clone()
}

// A shared weight keeps Segoe and YaHei UI aligned on mixed-script lines (G-007).
pub(crate) fn label(text: &'static str) -> Div {
    div()
        .font_weight(FontWeight::NORMAL)
        .text_size(px(15.))
        .child(text)
}

pub(crate) fn display(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font(SERIF.clone())
        .text_size(px(size))
        .line_height(px(size * 1.34))
        .child(text.into())
}

pub(crate) fn number(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font(MONO.clone())
        .text_size(px(size))
        .line_height(px(size + 6.))
        .child(text.into())
}

// One en space per word boundary, including the padded separators in page indexes.
fn tracked(text: &str) -> String {
    let mut label = String::with_capacity(text.len() * 4);
    for word in text.split_whitespace() {
        if !label.is_empty() {
            label.push('\u{2002}');
        }
        for (index, ch) in word.chars().enumerate() {
            if index > 0 {
                label.push('\u{200a}');
            }
            label.push(ch);
        }
    }
    label
}

pub(crate) fn catalog(text: &str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(11.))
        .line_height(px(16.))
        .whitespace_nowrap()
        .child(tracked(text))
}

#[cfg(test)]
mod tests {
    use super::tracked;

    #[test]
    fn tracking_stops_at_word_boundaries() {
        assert_eq!(tracked("至 02"), "至\u{2002}0\u{200a}2");
        assert_eq!(tracked("01  ·  A"), "0\u{200a}1\u{2002}·\u{2002}A");
        assert_eq!(tracked("RULE ROUTING").matches('\u{2002}').count(), 1);
    }
}
