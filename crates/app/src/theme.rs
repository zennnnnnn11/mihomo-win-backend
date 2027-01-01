//! Brushes follow `WinUI` in `Common_themeresources_any.xaml`.
//! A control can sit directly on the content layer, a card, or an opaque flyout.
use gpui::{App, Rgba, Window, WindowAppearance, rgb, rgba};
use mihomo_platform::backdrop::Session;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffectiveMaterial {
    Mica,
    Solid,
    Contrast,
}

impl EffectiveMaterial {
    pub(crate) fn resolve(
        enabled: bool,
        session: Session,
        apply_and_verify: impl FnOnce() -> bool,
    ) -> Self {
        if session.high_contrast {
            Self::Contrast
        } else if enabled
            && session.capabilities.supports_system_backdrop()
            && session.transparency
            && !session.remote
            && apply_and_verify()
        {
            Self::Mica
        } else {
            Self::Solid
        }
    }
}

pub(crate) struct Palette {
    pub(crate) material: EffectiveMaterial,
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

pub(crate) const APPS_EDGE: u32 = 0xb1_b7be;
pub(crate) const CLOSE: u32 = 0xc4_2b1c;
pub(crate) const SMOKE: u32 = 0x0000_004d;

impl Palette {
    fn new(dark: bool) -> Self {
        // XAML encodes alpha first. GPUI expects it last.
        let brush = |light: u32, night: u32| rgba(if dark { night } else { light }.rotate_left(8));
        let solid = |light, night| rgb(if dark { night } else { light });
        Self {
            material: EffectiveMaterial::Mica,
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

    fn solid(dark: bool) -> Self {
        Self {
            material: EffectiveMaterial::Solid,
            layer: rgb(if dark { 0x28_2828 } else { 0xf9_f9f9 }),
            card: rgb(if dark { 0x33_3333 } else { 0xfd_fdfd }),
            ..Self::new(dark)
        }
    }

    fn contrast(dark: bool) -> Self {
        let ink = rgb(if dark { 0xff_ffff } else { 0 });
        Self {
            material: EffectiveMaterial::Contrast,
            primary: ink,
            secondary: ink,
            tertiary: ink,
            // surface::control composites the elevated bevel over this stroke.
            stroke: ink.alpha(0.85),
            stroke_elevated: ink,
            card_stroke: ink,
            divider: ink,
            ..Self::solid(dark)
        }
    }

    pub(crate) fn with_material(&self, material: EffectiveMaterial) -> &'static Self {
        Self::cached(self.dark, material)
    }

    fn cached(dark: bool, material: EffectiveMaterial) -> &'static Self {
        static MICA: LazyLock<[Palette; 2]> = LazyLock::new(|| [false, true].map(Palette::new));
        static SOLID: LazyLock<[Palette; 2]> = LazyLock::new(|| [false, true].map(Palette::solid));
        static CONTRAST: LazyLock<[Palette; 2]> =
            LazyLock::new(|| [false, true].map(Palette::contrast));
        let palettes = match material {
            EffectiveMaterial::Mica => &MICA,
            EffectiveMaterial::Solid => &SOLID,
            EffectiveMaterial::Contrast => &CONTRAST,
        };
        &palettes[usize::from(dark)]
    }

    pub(crate) fn root(&self) -> Rgba {
        match self.material {
            EffectiveMaterial::Mica => rgba(0x0000_0000),
            EffectiveMaterial::Solid | EffectiveMaterial::Contrast => self.base,
        }
    }

    pub(crate) fn hero_wash(&self, state: crate::bridge::State) -> Option<Rgba> {
        use crate::bridge::State;
        if self.material == EffectiveMaterial::Contrast {
            return None;
        }
        let (light, dark) = match state {
            State::Running => (0x005f_b80f, 0x60cd_ff14),
            State::Failed(_) => (0xc42b_1c0a, 0xff99_a40f),
            State::Stopped
            | State::Offline
            | State::Connecting
            | State::Starting
            | State::Reloading
            | State::Stopping
            | State::Retrying => (0x0000_0006, 0xffff_ff0a),
        };
        Some(rgba(if self.dark { dark } else { light }))
    }

    pub(crate) fn primary_button(&self, hover: f32, pressed: f32) -> (Rgba, Rgba) {
        (
            self.accent
                .opacity(1. - 0.05 * (hover.max(pressed) + pressed)),
            self.on_accent,
        )
    }

    pub(crate) fn accent_fill(&self, hover: f32, pressed: f32) -> Rgba {
        self.accent.opacity(1. - 0.1 * (hover + pressed))
    }

    pub(crate) fn for_appearance(appearance: WindowAppearance) -> &'static Self {
        let dark = match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => false,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => true,
        };
        Self::cached(dark, EffectiveMaterial::Mica)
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
    fn material_checks_every_gate_before_dwm_and_requires_readback() {
        use mihomo_platform::backdrop::Capabilities;

        for build in [
            None,
            Some(19_045),
            Some(22_000),
            Some(22_620),
            Some(22_621),
            Some(26_100),
        ] {
            for flags in 0..64_u8 {
                let enabled = flags & 1 != 0;
                let direct_composition = flags & 2 != 0;
                let transparency = flags & 4 != 0;
                let remote = flags & 8 != 0;
                let high_contrast = flags & 16 != 0;
                let applied = flags & 32 != 0;
                let session = Session {
                    capabilities: Capabilities {
                        build,
                        direct_composition,
                    },
                    high_contrast,
                    remote,
                    transparency,
                };
                let mut requested = false;
                let material = EffectiveMaterial::resolve(enabled, session, || {
                    requested = true;
                    applied
                });
                let eligible = matches!(build, Some(22_621 | 26_100)) && flags & 31 == 7;
                assert_eq!(requested, eligible, "{session:?} flags={flags}");
                let expected = if high_contrast {
                    EffectiveMaterial::Contrast
                } else if eligible && applied {
                    EffectiveMaterial::Mica
                } else {
                    EffectiveMaterial::Solid
                };
                assert_eq!(material, expected, "{session:?} flags={flags}");
            }
        }
    }

    #[test]
    fn only_verified_mica_exposes_the_root() {
        for (appearance, base, layer, card) in [
            (WindowAppearance::Light, 0xf3_f3f3, 0xf9_f9f9, 0xfd_fdfd),
            (WindowAppearance::Dark, 0x20_2020, 0x28_2828, 0x33_3333),
        ] {
            let p = Palette::for_appearance(appearance);
            let mica = p.with_material(EffectiveMaterial::Mica);
            assert_eq!(mica.root(), rgba(0));
            assert!(mica.layer.a < 1. && mica.card.a < 1.);
            for material in [EffectiveMaterial::Solid, EffectiveMaterial::Contrast] {
                let p = p.with_material(material);
                assert_eq!(p.root(), rgb(base));
                assert_eq!(p.layer, rgb(layer));
                assert_eq!(p.card, rgb(card));
                assert!(contrast(p.card, p.secondary) >= 4.5);
                assert!(p.stroke.a < 1. && p.stroke.a <= p.stroke_elevated.a);
                if material == EffectiveMaterial::Contrast {
                    assert!(contrast(p.card, p.stroke) >= 3.);
                }
            }
        }
    }

    #[test]
    fn hero_wash_preserves_text_contrast_and_respects_contrast_mode() {
        use crate::bridge::State;
        use mihomo_backend::lifecycle::CoreFailure;
        for dark in [false, true] {
            for (state, light, night) in [
                (State::Running, 0x005f_b80f, 0x60cd_ff14),
                (State::Stopped, 0x0000_0006, 0xffff_ff0a),
                (State::Offline, 0x0000_0006, 0xffff_ff0a),
                (State::Failed(CoreFailure::Spawn), 0xc42b_1c0a, 0xff99_a40f),
            ] {
                let wash = rgba(if dark { night } else { light });
                for p in [Palette::new(dark), Palette::solid(dark)] {
                    assert_eq!(p.hero_wash(state), Some(wash));
                    let bg = p.base.blend(p.layer).blend(p.card).blend(wash);
                    assert!(contrast(bg, p.primary) >= 7.);
                    assert!(contrast(bg, p.secondary) >= 4.5);
                }
                assert_eq!(Palette::contrast(dark).hero_wash(state), None);
            }
        }
    }

    #[test]
    fn apps_tile_has_a_visible_outer_edge_in_both_themes() {
        let light = Palette::solid(false);
        let dark = Palette::solid(true);
        let edge = rgb(APPS_EDGE);
        // Both ends of the official Apps lower-left gradient.
        for tile in [rgb(0x55_595e), rgb(0x38_3b3d)] {
            assert!(contrast(light.base, tile) >= 3.);
            assert!(contrast(tile, edge) >= 3.);
        }
        assert!(contrast(dark.base, edge) >= 3.);
        assert!(contrast(dark.base.blend(dark.subtle_hover), edge) >= 3.);
    }

    #[test]
    fn primary_button_keeps_opaque_text_and_aa_contrast_through_press() {
        for dark in [false, true] {
            for p in [
                Palette::new(dark),
                Palette::solid(dark),
                Palette::contrast(dark),
            ] {
                let layer = p.base.blend(p.layer);
                for (over, press, opacity) in
                    [(0., 0., 1.), (1., 0., 0.95), (1., 1., 0.90), (0., 1., 0.90)]
                {
                    let (fill, text) = p.primary_button(over, press);
                    assert_eq!(fill, p.accent.alpha(opacity));
                    assert_eq!(text, p.on_accent.alpha(1.));
                    for bg in [p.base, layer, layer.blend(p.card), p.flyout] {
                        let ratio = contrast(bg.blend(fill), text);
                        assert!(ratio >= 4.5, "{dark} {opacity} {ratio}");
                    }
                }
            }
        }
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
