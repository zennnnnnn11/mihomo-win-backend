//! Neutral surfaces, with colour reserved for status and destructive actions.
use gpui::{Rgba, rgb};

pub(crate) const BACKGROUND: u32 = 0xf5_f5f7;
pub(crate) const INK: u32 = 0x1d_1d1f;
pub(crate) const GRAPHITE: u32 = 0x6e_6e73;
pub(crate) const MUTED: u32 = 0x86_868b;
pub(crate) const GREEN: u32 = 0x24_8a3d;
pub(crate) const RED: u32 = 0xd7_0015;
pub(crate) const WHITE: u32 = 0xff_ffff;
pub(crate) const SWITCH_OFF: u32 = 0xd1_d1d6;
pub(crate) const PRIMARY_HOVER: u32 = 0x32_3236;
pub(crate) const SECONDARY_HOVER: u32 = 0xea_eaec;
pub(crate) const SIDEBAR: u32 = 0x0000_0006;
pub(crate) const SCRIM: u32 = 0x0000_002e;
pub(crate) const THUMB_SHADOW: u32 = 0x0000_0033;
pub(crate) const LINE: u32 = 0x0000_0012;
pub(crate) const EDGE: u32 = 0x0000_000f;
pub(crate) const CONTROL: u32 = 0x0000_000b;

pub(crate) fn mix(a: u32, b: u32, t: f32) -> Rgba {
    rgb(a).blend(rgb(b).alpha(t))
}
