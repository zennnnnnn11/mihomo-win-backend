//! Cached scene subtree. All sprites refer to one texture in the GPUI atlas.
use gpui::{
    Bounds, Context, Corners, IntoElement, Render, RenderImage, Styled, Window, canvas, point, px,
    size,
};
use image::{Frame, Rgba, RgbaImage};
use std::sync::Arc;

const TILE: u32 = 128;

pub(crate) struct Grain(Arc<RenderImage>);

impl Grain {
    pub(crate) fn new() -> Self {
        let mut seed = 0x4d45_5249_u32;
        let tile = RgbaImage::from_fn(TILE, TILE, |_, _| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let [level, alpha, ..] = seed.to_le_bytes();
            // GPUI expects BGRA. Neutral noise is invariant under R/B exchange.
            Rgba([level, level, level, 4 + (alpha & 1)])
        });
        Self(Arc::new(RenderImage::new(vec![Frame::new(tile)])))
    }
}

impl Render for Grain {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let image = self.0.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let side = px(128. / window.scale_factor());
                let mut y = bounds.origin.y;
                while y < bounds.bottom() {
                    let mut x = bounds.origin.x;
                    while x < bounds.right() {
                        let tile = Bounds::new(point(x, y), size(side, side));
                        if window
                            .paint_image(bounds, tile, Corners::default(), image.clone(), 0, false)
                            .is_err()
                        {
                            return;
                        }
                        x += side;
                    }
                    y += side;
                }
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_repeatable_low_alpha_tile() {
        let a = Grain::new();
        let bytes = a.0.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 128 * 128 * 4);
        assert_eq!(Some(bytes), Grain::new().0.as_bytes(0));
        assert!(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| (4..=5).contains(&p[3]))
        );
    }
}
