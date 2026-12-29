//! Porcelain, graphite, cobalt and a single spot ink.
use gpui::{Rgba, rgb};

pub(crate) const PORCELAIN: u32 = 0xfa_f9f7;
pub(crate) const INK: u32 = 0x1c_1e22;
pub(crate) const GRAPHITE: u32 = 0x51_545c;
pub(crate) const MUTED: u32 = 0x73_7780;
pub(crate) const COBALT: u32 = 0x19_4bb7;
pub(crate) const RED: u32 = 0xd5_3128;
pub(crate) const WHITE: u32 = 0xff_ffff;
pub(crate) const LINE: u32 = 0x463c_3216;

pub(crate) fn mix(a: u32, b: u32, t: f32) -> Rgba {
    rgb(a).blend(rgb(b).alpha(t))
}
