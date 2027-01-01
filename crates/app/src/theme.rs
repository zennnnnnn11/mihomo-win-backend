//! Brushes follow `WinUI` in `Common_themeresources_any.xaml`.
//! A control can sit directly on the content layer, a card, or an opaque flyout.
use gpui::{App, Rgba, Window, WindowAppearance, rgb, rgba};
use std::sync::LazyLock;

pub(crate) struct Palette {
    pub(crate) dark: bool,
    pub(crate) base: Rgba,
    pub(crate) layer: Rgba,
    pub(crate) card: Rgba,
    pub(crate) flyout: Rgba,
    pub(crate) card_stroke: Rgba,
    pub(crate) divider: Rgba,
    pub(crate) primary: Rgba,
    pub(crate) secondary: Rgba,
    pub(crate) tertiary: Rgba,
    pub(crate) disabled: Rgba,
    pub(crate) segment_track: Rgba,
    pub(crate) segment_pill: Rgba,
    pub(crate) control: Rgba,
    pub(crate) control_hover: Rgba,
    pub(crate) control_pressed: Rgba,
    pub(crate) input_active: Rgba,
    pub(crate) stroke: Rgba,
    pub(crate) stroke_elevated: Rgba,
    pub(crate) strong: Rgba,
    pub(crate) subtle_hover: Rgba,
    pub(crate) subtle_pressed: Rgba,
    pub(crate) accent: Rgba,
    pub(crate) on_accent: Rgba,
    pub(crate) success: Rgba,
    pub(crate) caution: Rgba,
    pub(crate) critical: Rgba,
    pub(crate) success_bg: Rgba,
    pub(crate) caution_bg: Rgba,
    pub(crate) critical_bg: Rgba,
    pub(crate) attention_bg: Rgba,
}

pub(crate) const CLOSE: u32 = 0xc4_2b1c;
pub(crate) const SMOKE: u32 = 0x0000_004d;

impl Palette {
    fn new(dark: bool) -> Self {
        // XAML encodes alpha first. GPUI expects it last.
        let brush = |light: u32, night: u32| rgba(if dark { night } else { light }.rotate_left(8));
        let solid = |light, night| rgb(if dark { night } else { light });
        Self {
            dark,
            base: solid(0xf3_f3f3, 0x20_2020),
            layer: brush(0x80ff_ffff, 0x4c3a_3a3a),
            card: brush(0xb3ff_ffff, 0x0dff_ffff),
            flyout: solid(0xff_ffff, 0x2c_2c2c),
            card_stroke: brush(0x0f00_0000, 0x1900_0000),
            divider: brush(0x0f00_0000, 0x15ff_ffff),
            primary: brush(0xe400_0000, 0xffff_ffff),
            secondary: brush(0x9e00_0000, 0xc5ff_ffff),
            tertiary: brush(0x7200_0000, 0x87ff_ffff),
            disabled: brush(0x5c00_0000, 0x5dff_ffff),
            segment_track: brush(0x0900_0000, 0x2400_0000),
            segment_pill: solid(0xff_ffff, 0x40_4040),
            control: brush(0xb3ff_ffff, 0x0fff_ffff),
            control_hover: brush(0x80f9_f9f9, 0x15ff_ffff),
            control_pressed: brush(0x4df9_f9f9, 0x08ff_ffff),
            input_active: brush(0xffff_ffff, 0xb31e_1e1e),
            stroke: brush(0x0f00_0000, 0x12ff_ffff),
            stroke_elevated: brush(0x2900_0000, 0x18ff_ffff),
            strong: brush(0x7200_0000, 0x8bff_ffff),
            subtle_hover: brush(0x0900_0000, 0x0fff_ffff),
            subtle_pressed: brush(0x0600_0000, 0x0aff_ffff),
            accent: solid(0x00_5fb8, 0x60_cdff),
            on_accent: solid(0xff_ffff, 0x00_0000),
            success: solid(0x0f_7b0f, 0x6c_cb5f),
            caution: solid(0x9d_5d00, 0xfc_e100),
            critical: solid(CLOSE, 0xff_99a4),
            success_bg: solid(0xdf_f6dd, 0x39_3d1b),
            caution_bg: solid(0xff_f4ce, 0x43_3519),
            critical_bg: solid(0xfd_e7e9, 0x44_2726),
            attention_bg: solid(0xf7_f7f7, 0x2e_2e2e),
        }
    }

    pub(crate) fn accent_fill(&self, hover: f32, pressed: f32) -> Rgba {
        self.accent.opacity(1. - 0.1 * (hover + pressed))
    }

    pub(crate) fn for_appearance(appearance: WindowAppearance) -> &'static Self {
        static LIGHT: LazyLock<Palette> = LazyLock::new(|| Palette::new(false));
        static DARK: LazyLock<Palette> = LazyLock::new(|| Palette::new(true));
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => &LIGHT,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => &DARK,
        }
    }

    #[cfg(not(all(test, feature = "visual-tests")))]
    pub(crate) fn for_window(window: &Window, _: &App) -> &'static Self {
        Self::for_appearance(window.appearance())
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn for_window(window: &Window, cx: &App) -> &'static Self {
        if let Some(theme) = cx.try_global::<crate::visual_tests::Appearance>() {
            return Self::for_appearance(theme.0);
        }
        Self::for_appearance(window.appearance())
    }
}

// Rgba::blend preserves the lower layer's alpha, which would make transitions
// between transparent and opaque brushes jump at their endpoints.
pub(crate) fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    a.blend(b.alpha(t)).alpha(a.a + (b.a - a.a) * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgba) -> f32 {
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }

    fn contrast(bg: Rgba, fg: Rgba) -> f32 {
        let a = luminance(bg);
        let b = luminance(bg.blend(fg));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn segment_labels_keep_contrast_on_layer_card_and_flyout() {
        for dark in [false, true] {
            let p = Palette::new(dark);
            let layer = p.base.blend(p.layer);
            let selected = contrast(p.segment_pill, p.primary);
            assert!(selected >= 7.);
            assert!(contrast(p.segment_pill.blend(p.subtle_pressed), p.primary) >= 7.);
            for bg in [layer, layer.blend(p.card), p.flyout] {
                let trough = bg.blend(p.segment_track);
                let idle = contrast(trough, p.secondary);
                let hover = contrast(trough.blend(p.subtle_hover), p.secondary);
                assert!(idle >= 4.5 && hover >= 4.5);
                assert!(luminance(p.segment_pill) > luminance(trough));
            }
        }
    }

    #[test]
    fn readable_on_both_layer_stacks() {
        for dark in [false, true] {
            let p = Palette::new(dark);
            let layer = p.base.blend(p.layer);
            for bg in [
                p.base,
                layer,
                layer.blend(p.card),
                p.flyout,
                p.success_bg,
                p.caution_bg,
                p.critical_bg,
            ] {
                assert!(contrast(bg, p.primary) >= 7.);
                assert!(contrast(bg, p.secondary) >= 4.5);
                assert!(contrast(bg, p.accent) >= 3.);
            }
            let selected = layer
                .blend(p.subtle_hover.opacity(0.5))
                .blend(p.accent.alpha(0.04));
            for bg in [layer.blend(p.card), selected] {
                for status in [p.success, p.caution, p.critical] {
                    assert!(contrast(bg, status) >= 4.5);
                }
            }
            assert!(contrast(p.success_bg, p.success) >= 4.5);
            assert!(contrast(p.critical_bg, p.critical) >= 4.5);
            assert!(contrast(p.accent, p.on_accent) >= 4.5);
            assert!(contrast(p.base, p.tertiary) > contrast(p.base, p.disabled));
        }
    }
}
