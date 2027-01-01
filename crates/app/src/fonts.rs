//! Detect native Windows font families before GPUI caches any lookups.
use gpui::App;
use std::sync::OnceLock;

static INSTALLED: OnceLock<Families> = OnceLock::new();
#[derive(Clone, Copy, Default)]
pub(crate) struct Families {
    pub(crate) cascadia: bool,
}

pub(crate) fn register(cx: &App) {
    if INSTALLED.get().is_some() {
        return;
    }
    let names = cx.text_system().all_font_names();
    INSTALLED.get_or_init(|| Families {
        cascadia: names.iter().any(|s| s == "Cascadia Mono"),
    });
}

pub(crate) fn families() -> Families {
    INSTALLED.get().copied().unwrap_or_default()
}

#[cfg(all(test, feature = "visual-tests"))]
pub(crate) fn verify(cx: &App) -> Result<(), Box<dyn std::error::Error>> {
    use crate::typography::{medium, semibold, ui};
    let system = cx.text_system();
    let typesetter = gpui::WindowTextSystem::new(system.clone());
    let snippet = "mode: 规则";
    let code = typesetter.shape_line(
        snippet.into(),
        gpui::px(13.),
        &crate::typography::code_runs(snippet, gpui::black()),
        None,
    );
    assert_eq!(
        code.runs.first().map(|r| r.font_id),
        Some(system.resolve_font(&crate::typography::mono()))
    );
    assert!(code.runs.len() >= 2);
    for font in [ui(), medium(), semibold()] {
        let id = system.resolve_font(&font);
        let _ = system.advance(id, gpui::px(16.), 'M')?;
        let shape = |text: &'static str| {
            let run = gpui::TextRun {
                len: text.len(),
                font: font.clone(),
                color: gpui::black(),
                underline: None,
                background_color: None,
                strikethrough: None,
            };
            typesetter.shape_line(text.into(), gpui::px(16.), &[run], None)
        };
        let line = shape("Mica 半透明窗口");
        assert!(!line.runs.is_empty());
        assert_eq!(shape("1111").width, shape("8888").width);
    }
    Ok(())
}
