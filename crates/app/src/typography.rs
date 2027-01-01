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

// MiSans uses non-CSS OS/2 weight classes. DirectWrite matches these exactly.
static SANS_MISANS: LazyLock<Font> = LazyLock::new(|| Font {
    weight: FontWeight(330.),
    ..stack("MiSans", &["Segoe UI Variable Text", "Microsoft YaHei UI"])
});
static SANS_SYSTEM: LazyLock<Font> = LazyLock::new(|| {
    stack(
        "Segoe UI Variable Text",
        &["Microsoft YaHei UI", "Segoe UI"],
    )
});
static MONO_CASCADIA: LazyLock<Font> =
    LazyLock::new(|| stack("Cascadia Mono", &["MiSans", "Microsoft YaHei UI"]));
static MONO_CONSOLAS: LazyLock<Font> =
    LazyLock::new(|| stack("Consolas", &["MiSans", "Microsoft YaHei UI"]));

pub(crate) fn mono() -> Font {
    if crate::fonts::families().cascadia {
        MONO_CASCADIA.clone()
    } else {
        MONO_CONSOLAS.clone()
    }
}
pub(crate) fn ui() -> Font {
    if crate::fonts::families().misans {
        SANS_MISANS.clone()
    } else {
        SANS_SYSTEM.clone()
    }
}

pub(crate) fn medium() -> Font {
    let mut font = ui();
    if crate::fonts::families().misans {
        font.weight = FontWeight(380.);
    }
    font
}

pub(crate) fn semibold() -> Font {
    Font {
        weight: if crate::fonts::families().misans {
            FontWeight(520.)
        } else {
            FontWeight::SEMIBOLD
        },
        ..ui()
    }
}

fn text(value: impl Into<SharedString>, font: Font, size: f32, line: f32) -> Div {
    div()
        .font(font)
        .text_size(px(size))
        .line_height(px(line))
        .child(value.into())
}

pub(crate) fn label(value: impl Into<SharedString>) -> Div {
    text(value, ui(), 14., 20.)
}

pub(crate) fn body_strong(value: impl Into<SharedString>) -> Div {
    text(value, semibold(), 14., 20.)
}

pub(crate) fn subtitle(value: impl Into<SharedString>) -> Div {
    text(value, semibold(), 20., 28.)
}

pub(crate) fn title(value: impl Into<SharedString>) -> Div {
    text(value, semibold(), 28., 36.)
}

pub(crate) fn number(text_value: impl Into<SharedString>, size: f32) -> Div {
    text(
        text_value,
        ui(),
        size,
        if size <= 12. { 16. } else { size + 6. },
    )
}

pub(crate) fn caption(value: &str) -> Div {
    text(value.to_owned(), medium(), 12., 16.).whitespace_nowrap()
}
// DirectWrite builds GPUI fallback mappings from system fonts only.
// Explicit CJK runs also work with a private, uninstalled MiSans family.
pub(crate) fn code_runs(text: &str, color: gpui::Hsla) -> Vec<gpui::TextRun> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut wide = false;
    let run = |len, wide| gpui::TextRun {
        len,
        color,
        font: if wide { ui() } else { mono() },
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if !text.is_ascii() {
        for (i, ch) in text.char_indices() {
            let next = matches!(ch,'\u{2e80}'..='\u{9fff}'|'\u{f900}'..='\u{faff}'|'\u{ff01}'..='\u{ff60}');
            if next != wide {
                if i > start {
                    runs.push(run(i - start, wide));
                }
                start = i;
                wide = next;
            }
        }
    }
    runs.push(run(text.len() - start, wide));
    runs
}
