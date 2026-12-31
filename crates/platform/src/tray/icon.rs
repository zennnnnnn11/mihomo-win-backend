use crate::{Error, Result, native};
use windows::Win32::{
    Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
        HBITMAP,
    },
    UI::HiDpi::GetSystemMetricsForDpi,
    UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, HICON, ICONINFO, SM_CXSMICON, SM_CYSMICON,
    },
};

// Flatten the Rule pose once per icon, in the same 48-unit space as Meridian.svg.
// The tray thread has no GPUI window or graphics session.
type Point = (f32, f32);

fn cubic([start, first, second, end]: [f32; 4], t: f32) -> f32 {
    let u = 1. - t;
    start * u * u * u + 3. * first * t * u * u + 3. * second * t * t * u + end * t * t * t
}

fn curve(path: &mut Vec<Point>, [start, first, second, end]: [Point; 4]) {
    for i in 0_u8..16 {
        let t = f32::from(i) / 16.;
        path.push((
            cubic([start.0, first.0, second.0, end.0], t),
            cubic([start.1, first.1, second.1, end.1], t),
        ));
    }
}

fn flower() -> Vec<Point> {
    // Twelve knots per petal. The neighboring knots set the two cubic tangents.
    let knots: Vec<_> = (0_u8..96)
        .map(|i| {
            let petal = f32::from(i) / 96. * 8.;
            let offset = petal - petal.round();
            let t = 2. * offset.abs();
            let x = offset.signum() * cubic([0., 0.22, 0.323, 0.282], t);
            let y = -cubic([1., 1., 0.85, 0.681], t);
            let (sin, cos) = (petal.round() * std::f32::consts::FRAC_PI_4).sin_cos();
            (
                21.55 + 19.5 * (x * cos - y * sin),
                26.4 + 19.5 * (x * sin + y * cos),
            )
        })
        .collect();
    let control = |p: Point, prev: Point, next: Point| {
        (p.0 + (next.0 - prev.0) / 6., p.1 + (next.1 - prev.1) / 6.)
    };
    let mut path = Vec::with_capacity(96 * 16);
    for i in 0..96 {
        let start = knots[i];
        let end = knots[(i + 1) % 96];
        curve(
            &mut path,
            [
                start,
                control(start, knots[(i + 95) % 96], end),
                control(end, knots[(i + 2) % 96], start),
                end,
            ],
        );
    }
    path
}

fn star() -> Vec<Point> {
    let mut path = Vec::with_capacity(12 * 16);
    for side in 0_u8..4 {
        let (sin, cos) = (f32::from(side) * std::f32::consts::FRAC_PI_2).sin_cos();
        let at = |x: f32, y: f32| {
            (
                40. + 6.85 * (x * cos - y * sin),
                8. + 6.85 * (x * sin + y * cos),
            )
        };
        let top = at(0., -1.);
        let shoulder = at(0.15, -0.8);
        let tip = at(0.8, -0.15);
        curve(&mut path, [top, at(0.1, -1.), at(0.114, -0.942), shoulder]);
        curve(
            &mut path,
            [shoulder, at(0.267, -0.353), at(0.353, -0.267), tip],
        );
        curve(
            &mut path,
            [tip, at(0.942, -0.114), at(1., -0.1), at(1., 0.)],
        );
    }
    path
}

// The half-open test counts a shared vertex only once. Reuse crossings across
// the entire subpixel row instead of walking every curve for every sample.
fn crossings(path: &[Point], y: f32, edges: &mut Vec<f32>) {
    edges.clear();
    for (&(x0, y0), &(x1, y1)) in path.iter().zip(path.iter().cycle().skip(1)) {
        if (y0 > y) != (y1 > y) {
            edges.push(x0 + (x1 - x0) * (y - y0) / (y1 - y0));
        }
    }
    edges.sort_unstable_by(f32::total_cmp);
}

#[derive(Clone, Copy, Default)]
struct Coverage {
    blue: u32,
    white: u32,
    shine: u32,
}
impl Coverage {
    // The DIB stores B,G,R,A in little-endian order. Uncovered samples
    // contribute zero to all four channels, including alpha.
    fn bgra(self) -> u32 {
        let channel = |blue: u32, shine: u32| {
            (self.white * 255 + self.blue * blue + self.shine * shine + 32) / 64
        };
        (channel(255, 255) << 24)
            | (channel(0, 16) << 16)
            | (channel(95, 130) << 8)
            | channel(184, 213)
    }
}

// Sample the center of every cell in an 8 × 8 grid. Each cell spans 48/8
// view-box units divided by the corresponding bitmap dimension.
fn rasterize(width: u16, height: u16, mut emit: impl FnMut(u32)) {
    let petals = flower();
    let spark = star();
    let mut body = Vec::new();
    let mut light = Vec::new();
    let mut row = vec![Coverage::default(); usize::from(width)];
    let axis = |i: u16, extent: u16| (f32::from(i) + 0.5) * 6. / f32::from(extent);
    let inside = |edges: &[f32], x: f32| edges.partition_point(|&edge| edge <= x) % 2 == 1;
    for y in 0..height {
        row.fill(Coverage::default());
        for sub in 8 * y..8 * y + 8 {
            let sy = axis(sub, height);
            crossings(&petals, sy, &mut body);
            crossings(&spark, sy, &mut light);
            let dy = sy - sy.clamp(22.965, 29.115);
            for col in 0..8 * width {
                let sx = axis(col, width);
                let pixel = &mut row[usize::from(col / 8)];
                let dx = (sx - 21.99).abs() - 4.25;
                if inside(&light, sx) {
                    pixel.shine += 1;
                } else if dx * dx + dy * dy <= 2.225_f32.powi(2) {
                    pixel.white += 1;
                } else if inside(&body, sx) {
                    pixel.blue += 1;
                }
            }
        }
        for pixel in &row {
            emit(pixel.bgra());
        }
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: Private GDI bitmap, never selected into a DC. CreateIconIndirect copies it.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

pub(super) struct Icon(pub(super) HICON);
impl Icon {
    pub(super) fn new(dpi: u32) -> Result<Self> {
        let dimension = |metric| -> Result<u16> {
            // SAFETY: Read-only lookup of a small icon dimension.
            let value = unsafe { GetSystemMetricsForDpi(metric, dpi) };
            if !(1..=512).contains(&value) {
                return Err(Error::Invalid("small icon size"));
            }
            Ok(value.try_into()?)
        };
        let width = dimension(SM_CXSMICON)?;
        let height = dimension(SM_CYSMICON)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: native::bytes::<BITMAPINFOHEADER>()?,
                biWidth: width.into(),
                biHeight: -i32::from(height),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: Valid BI_RGB header, top-down, no mapping. GDI allocates
        // width*height DWORDs and writes their address to bits.
        let color = Bitmap(unsafe {
            CreateDIBSection(
                None,
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )?
        });
        if bits.is_null() {
            return Err(Error::Invalid("icon pixels"));
        }
        // SAFETY: DWORD-aligned, tightly packed 32bpp allocation bounded above,
        // exclusively borrowed before GDI reads it. Initialize without reading.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(
                bits.cast::<std::mem::MaybeUninit<u32>>(),
                usize::from(width) * usize::from(height),
            )
        };
        let mut index = 0;
        rasterize(width, height, |color| {
            pixels[index].write(color);
            index += 1;
        });
        let zeros = vec![0u16; usize::from(width).div_ceil(16) * usize::from(height)];
        // SAFETY: Monochrome bitmap rows are WORD-aligned. zeros spans all rows.
        let mask = unsafe {
            CreateBitmap(
                width.into(),
                height.into(),
                1,
                1,
                Some(zeros.as_ptr().cast()),
            )
        };
        if mask.is_invalid() {
            return Err(Error::Invalid("icon mask"));
        }
        let mask = Bitmap(mask);
        let icon = ICONINFO {
            fIcon: true.into(),
            hbmMask: mask.0,
            hbmColor: color.0,
            ..Default::default()
        };
        // SAFETY: Both owned bitmaps survive this synchronous copy.
        Ok(Self(unsafe { CreateIconIndirect(&raw const icon)? }))
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: This is a private, non-shared CreateIconIndirect result.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_pixels_are_premultiplied_at_windows_scales() {
        for n in [16, 20, 24, 28, 32, 40, 48, 64, 97, 128] {
            let mut pixels = Vec::new();
            rasterize(n, n, |pixel| pixels.push(pixel));
            assert_eq!(pixels.len(), usize::from(n).pow(2));
            let at = |x: u16, y: u16| {
                pixels[usize::from(y * n / 48) * usize::from(n) + usize::from(x * n / 48)]
            };
            assert_eq!(at(0, 0), 0);
            assert_eq!(at(21, 10), 0xff00_5fb8);
            for x in [17, 26] {
                assert!(at(x, 26).to_be_bytes()[1] >= 170);
            }
            let [alpha, red, green, blue] = at(40, 8).to_be_bytes();
            assert!(alpha > 100 && red > 0 && red < 30 && green < blue);
            let mut partial = false;
            for color in pixels {
                let [a, r, g, b] = color.to_be_bytes();
                partial |= a > 0 && a < 255;
                assert!(r <= a && g <= a && b <= a);
            }
            assert!(partial);
        }
    }
}
