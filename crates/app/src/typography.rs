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
static SANS: LazyLock<Font> = LazyLock::new(|| {
    if crate::fonts::families().misans {
        Font {
            weight: FontWeight(330.),
            ..stack("MiSans", &["Segoe UI Variable Text", "Microsoft YaHei UI"])
        }
    } else {
        stack(
            "Segoe UI Variable Text",
            &["Microsoft YaHei UI", "Segoe UI"],
        )
    }
});
static MONO: LazyLock<Font> = LazyLock::new(|| {
    let family = if crate::fonts::families().cascadia {
        "Cascadia Mono"
    } else {
        "Consolas"
    };
    stack(family, &["MiSans", "Microsoft YaHei UI"])
});

pub(crate) fn mono() -> Font {
    MONO.clone()
}
pub(crate) fn ui() -> Font {
    SANS.clone()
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

pub(crate) fn label(text: &'static str) -> Div {
    div().font(medium()).text_size(px(15.)).child(text)
}

pub(crate) fn display(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font(semibold())
        .text_size(px(size))
        .line_height(px(size * 1.34))
        .child(text.into())
}

pub(crate) fn number(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font(ui())
        .text_size(px(size))
        .line_height(px(size + 6.))
        .child(text.into())
}

pub(crate) fn caption(text: &str) -> Div {
    div()
        .font(medium())
        .text_size(px(12.))
        .line_height(px(17.))
        .whitespace_nowrap()
        .child(text.to_owned())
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
