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

// Integrate an 8x8 subpixel grid in each pixel. A fourth-order superellipse
// keeps the shoulders smooth even at 16 px. Coverage premultiplies all channels.
fn pixel(x: u16, y: u16, width: u16, height: u16) -> u32 {
    let axis = |value: u16, sample: u16, extent: u16| {
        (f32::from(value) + (f32::from(sample) + 0.5) / 8.) * 2. / f32::from(extent) - 1.
    };
    let mut ink = 0_u32;
    let mut white = 0_u32;
    for row in 0..8 {
        let dy = axis(y, row, height);
        for col in 0..8 {
            let dx = axis(x, col, width);
            if (dx + 0.4).powi(2) + dy.powi(2) <= 0.21_f32.powi(2)
                || (dx - 0.32).powi(2) + (dy.abs() - 0.36).powi(2) <= 0.19_f32.powi(2)
            {
                white += 1;
            } else if dx.powi(4) + dy.powi(4) <= 1. {
                ink += 1;
            }
        }
    }
    let channel = |color: u32| (255 * white + color * ink + 32) / 64;
    (channel(255) << 24) | (channel(29) << 16) | (channel(29) << 8) | channel(31)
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
        for (slot, (x, y)) in pixels
            .iter_mut()
            .zip((0..height).flat_map(|y| (0..width).map(move |x| (x, y))))
        {
            slot.write(pixel(x, y, width, height));
        }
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
    fn brand_has_symmetric_premultiplied_edges_at_windows_scales() {
        for n in [16, 20, 24, 32] {
            assert_eq!(pixel(0, 0, n, n), 0);
            assert!(pixel(n * 3 / 10, n / 2, n, n).to_be_bytes()[2] >= 195);
            assert_eq!(pixel(n / 2, n / 8, n, n), 0xff1d_1d1f);
            let mut partial = false;
            for y in 0..n {
                for x in 0..n {
                    let color = pixel(x, y, n, n);
                    assert_eq!(color, pixel(x, n - 1 - y, n, n));
                    let [a, r, g, b] = color.to_be_bytes();
                    partial |= a > 0 && a < 255;
                    assert!(r <= a && g <= a && b <= a);
                }
            }
            assert!(partial);
        }
    }
}
