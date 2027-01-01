//! Register private fonts before GPUI caches any family lookups.
use gpui::App;
use std::{borrow::Cow, path::PathBuf, sync::OnceLock};

const FACES: [&str; 4] = ["Regular", "Medium", "Semibold", "Bold"];
static INSTALLED: OnceLock<Families> = OnceLock::new();
#[derive(Clone, Copy, Default)]
pub(crate) struct Families {
    pub(crate) misans: bool,
    pub(crate) cascadia: bool,
}

fn files(roots: &[PathBuf]) -> Vec<Cow<'static, [u8]>> {
    FACES
        .iter()
        .filter_map(|face| {
            let name = format!("MiSans-{face}.ttf");
            roots
                .iter()
                .find_map(|dir| std::fs::read(dir.join(&name)).ok())
                .map(Cow::Owned)
        })
        .collect()
}

pub(crate) fn register(cx: &App) {
    if INSTALLED.get().is_some() {
        return;
    }
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("fonts"));
    }
    #[cfg(any(debug_assertions, test))]
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fonts"));
    let fonts = files(&roots);
    let system = cx.text_system();
    if !fonts.is_empty() {
        let _ = system.add_fonts(fonts);
    }
    let names = system.all_font_names();
    INSTALLED.get_or_init(|| Families {
        misans: names.iter().any(|s| s == "MiSans"),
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
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fonts");
    if !FACES
        .iter()
        .all(|name| dir.join(format!("MiSans-{name}.ttf")).is_file())
    {
        assert!(
            system
                .advance(system.resolve_font(&ui()), gpui::px(16.), 'M')
                .is_ok()
        );
        return Ok(());
    }
    assert!(families().misans);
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
    assert_eq!(
        code.runs.last().map(|r| r.font_id),
        Some(system.resolve_font(&ui()))
    );
    let mut bold = ui();
    bold.weight = gpui::FontWeight(630.);
    let mut advances = Vec::new();
    for font in [ui(), medium(), semibold(), bold] {
        let id = system.resolve_font(&font);
        assert_eq!(
            system
                .get_font_for_id(id)
                .ok_or("MiSans missing")?
                .family
                .as_str(),
            "MiSans"
        );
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
        assert!(!line.runs.is_empty() && line.runs.iter().all(|r| r.font_id == id));
        assert_eq!(shape("1111").width, shape("8888").width);
        // GPUI can assign separate IDs to requests for the very same face.
        advances.push(system.advance(id, gpui::px(1000.), 'M')?.width);
    }
    assert!(
        advances.windows(2).all(|pair| pair[0] < pair[1]),
        "{advances:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_fonts_take_priority_and_missing_faces_are_optional() {
        let local = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let roots = [local.path().to_owned(), dev.path().to_owned()];
        assert_eq!(files(&roots).len(), 0);
        std::fs::write(local.path().join("MiSans-Regular.ttf"), b"local").unwrap();
        std::fs::write(dev.path().join("MiSans-Regular.ttf"), b"other").unwrap();
        std::fs::write(dev.path().join("MiSans-Medium.ttf"), b"medium").unwrap();
        let data = files(&roots);
        assert_eq!(data.len(), 2);
        assert_eq!(data[0].as_ref(), b"local");
        assert_eq!(data[1].as_ref(), b"medium");
    }
}
