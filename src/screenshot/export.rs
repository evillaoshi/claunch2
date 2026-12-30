//! CPU rendering and export for the screenshot editor.
//!
//! Composes annotation marks onto a frozen frame into an RGBA buffer, then
//! encodes PNG/JPEG/BMP and publishes the result to the Windows clipboard
//! as CF_DIB (+ optional CF_HDROP for a temporary file).

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::GlobalFree;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP};

use crate::screenshot::capture::CapturedFrame;
use crate::screenshot::model::{Mark, MarkKind, Pt};

#[derive(Clone, Copy)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Bmp,
}

impl ImageFormat {
    fn extension(&self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Bmp => "bmp",
        }
    }
}

/// Compose marks over the captured frame. The returned buffer is RGBA,
/// top-down, and uses the same pixel geometry as the frozen frame.
pub fn compose(frame: &CapturedFrame, marks: &[Mark]) -> Vec<u8> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut rgba = frame.to_rgba();
    for mark in marks {
        if matches!(mark.kind, MarkKind::Text { .. }) {
            continue; // drawn with GDI for real glyphs
        }
        draw_mark(&mut rgba, w, h, frame.origin_x, frame.origin_y, mark);
    }
    // Draw all text marks with system GDI so exported glyphs match the screen.
    draw_text_marks_gdi(&mut rgba, w, h, frame.origin_x, frame.origin_y, marks);
    rgba
}

/// Rasterize text annotations with Win32 GDI using the system UI font.
fn draw_text_marks_gdi(rgba: &mut [u8], w: usize, h: usize, ox: i32, oy: i32, marks: &[Mark]) {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateCompatibleBitmap, CreateFontW, DeleteDC, DeleteObject, GetDC,
        GetDIBits, SelectObject, SetBkMode, SetDIBits, SetTextColor, TextOutW, DrawTextW, BITMAPINFO,
        BITMAPINFOHEADER, DIB_RGB_COLORS, DEFAULT_CHARSET, FW_NORMAL, FW_BOLD, HGDIOBJ, HFONT, TRANSPARENT,
        ANTIALIASED_QUALITY, DT_CENTER, DT_VCENTER, DT_SINGLELINE,
        FONT_OUTPUT_PRECISION, FONT_CLIP_PRECISION,
    };
    unsafe {
        let screen = GetDC(None);
        if screen.0.is_null() { return; }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w as i32, h as i32);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        // Upload RGBA as DIB (top-down) converting to BGRA.
        let mut bgra = vec![0u8; rgba.len()];
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            bgra[i*4..i*4+4].copy_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32,
                biCompression: 0, ..Default::default()
            },
            ..Default::default()
        };
        SetDIBits(Some(mem), bmp, 0, h as u32, bgra.as_ptr() as *const core::ffi::c_void, &info, DIB_RGB_COLORS);

        for mark in marks {
            if let MarkKind::Text { text } = &mark.kind {
                let color = mark.props.color;
                let rgb = color & 0x00FF_FFFF;
                let cr = ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF); // RGB->BGR COLORREF
                let height = -(mark.props.font_size as i32); // positive height, matches screen
                let font = CreateFontW(height, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
                    DEFAULT_CHARSET,
                    windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                    windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                    windows::Win32::Graphics::Gdi::FONT_QUALITY(0), 0,
                    windows::core::w!("Microsoft YaHei UI"));
                let old_font = SelectObject(mem, HGDIOBJ(font.0));
                SetTextColor(mem, windows::Win32::Foundation::COLORREF(cr));
                SetBkMode(mem, TRANSPARENT);
                let x = (mark.a.0 - ox as f32) as i32;
                let y = (mark.a.1 - oy as f32) as i32;
                for (row, line) in text.lines().enumerate() {
                    let wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = TextOutW(mem, x, y + row as i32 * (mark.props.font_size as i32 + 2), &wide);
                }
                let _ = SelectObject(mem, old_font);
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
        // Serial numbers: antialiased GDI glyphs centred in the badge (matches
        // the preview's shaped text and LumaShot's DirectWrite digits, instead
        // of the old blocky bitmap digits).
        for mark in marks {
            if let MarkKind::Number { value } = &mark.kind {
                if mark.props.opacity <= 0.001 { continue; }
                let r = mark.props.number_size / 2.0;
                let font_px = (r * 1.35).max(10.0);
                let cx = mark.a.0 - ox as f32;
                let cy = mark.a.1 - oy as f32;
                let font = CreateFontW(-(font_px.round() as i32), 0, 0, 0, FW_BOLD.0 as i32, 0, 0, 0,
                    DEFAULT_CHARSET, FONT_OUTPUT_PRECISION(0), FONT_CLIP_PRECISION(0),
                    ANTIALIASED_QUALITY, 0, windows::core::w!("Segoe UI"));
                let old_font = SelectObject(mem, HGDIOBJ(font.0));
                SetTextColor(mem, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
                SetBkMode(mem, TRANSPARENT);
                let label = value.to_string();
                let mut wide: Vec<u16> = label.encode_utf16().collect();
                let mut rect = windows::Win32::Foundation::RECT {
                    left: (cx - r) as i32, top: (cy - r) as i32,
                    right: (cx + r) as i32, bottom: (cy + r) as i32,
                };
                let _ = DrawTextW(mem, &mut wide, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = SelectObject(mem, old_font);
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
        GetDIBits(mem, bmp, 0, h as u32, Some(bgra.as_mut_ptr() as *mut core::ffi::c_void), &mut info, DIB_RGB_COLORS);
        for (i, p) in bgra.chunks_exact(4).enumerate() {
            rgba[i*4..i*4+4].copy_from_slice(&[p[2], p[1], p[0], 255]);
        }
        let _ = SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(None, screen);
            }
}

fn pixel_set(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, color: [u8; 4], alpha: f32) {
    if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
        return;
    }
    let i = ((y as usize) * w + (x as usize)) * 4;
    if alpha >= 1.0 {
        buf[i..i + 4].copy_from_slice(&color);
    } else {
        for c in 0..3 {
            let src = color[c] as f32;
            let dst = buf[i + c] as f32;
            buf[i + c] = (dst * (1.0 - alpha) + src * alpha).round().clamp(0.0, 255.0) as u8;
        }
        buf[i + 3] = 255;
    }
}

fn draw_line(buf: &mut [u8], w: usize, h: usize, a: Pt, b: Pt, color: [u8; 4], width: f32, alpha: f32) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let steps = dx.abs().max(dy.abs()).ceil() as usize + 1;
    let radius = (width / 2.0).max(0.0);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = a.0 + dx * t;
        let y = a.1 + dy * t;
        let xr = radius.ceil() as i32;
        for oy in -xr..=xr {
            for ox in -xr..=xr {
                if (ox as f32).powi(2) + (oy as f32).powi(2) <= radius.powi(2) + 1.0 {
                    pixel_set(buf, w, h, x as i32 + ox, y as i32 + oy, color, alpha);
                }
            }
        }
    }
}

fn rgba_of(color: u32, opacity: f32) -> [u8; 4] {
    let rgb = color & 0x00FF_FFFF;
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    let a = opacity.clamp(0.0, 1.0) * 255.0;
    [r, g, b, a.round().clamp(0.0, 255.0) as u8]
}

fn fill_rect(buf: &mut [u8], w: usize, h: usize, l: f32, t: f32, r: f32, b: f32, color: [u8;4], alpha: f32) {
    for y in (t as i32)..=(b as i32) {
        for x in (l as i32)..=(r as i32) {
            pixel_set(buf, w, h, x, y, color, alpha);
        }
    }
}

fn draw_circle_aa(buf: &mut [u8], w: usize, h: usize, cx: f32, cy: f32, radius: f32, color: [u8; 4], alpha: f32) {
    let l = (cx - radius - 1.0).floor() as i32;
    let t = (cy - radius - 1.0).floor() as i32;
    let r = (cx + radius + 1.0).ceil() as i32;
    let b = (cy + radius + 1.0).ceil() as i32;
    const SAMPLES: [(f32, f32); 16] = [
        (0.125, 0.125), (0.375, 0.125), (0.625, 0.125), (0.875, 0.125),
        (0.125, 0.375), (0.375, 0.375), (0.625, 0.375), (0.875, 0.375),
        (0.125, 0.625), (0.375, 0.625), (0.625, 0.625), (0.875, 0.625),
        (0.125, 0.875), (0.375, 0.875), (0.625, 0.875), (0.875, 0.875),
    ];
    for y in t..=b {
        for x in l..=r {
            let inside = SAMPLES.iter().filter(|&&(sx, sy)| {
                let dx = x as f32 + sx - cx;
                let dy = y as f32 + sy - cy;
                dx * dx + dy * dy <= radius * radius
            }).count() as f32 / SAMPLES.len() as f32;
            if inside > 0.0 { pixel_set(buf, w, h, x, y, color, alpha * inside); }
        }
    }
}

fn draw_mark(buf: &mut [u8], w: usize, h: usize, ox: i32, oy: i32, mark: &Mark) {
    let color = rgba_of(mark.props.color, mark.props.opacity);
    let a = (mark.a.0 - ox as f32, mark.a.1 - oy as f32);
    let b = (mark.b.0 - ox as f32, mark.b.1 - oy as f32);
    match &mark.kind {
        MarkKind::Rectangle => {
            let l = a.0.min(b.0); let t = a.1.min(b.1);
            let r = a.0.max(b.0); let bm = a.1.max(b.1);
            if let Some(fc) = mark.props.fill_color {
                fill_rect(buf, w, h, l, t, r, bm, rgba_of(fc, 1.0), mark.props.fill_opacity);
            }
            draw_line(buf, w, h, a, (b.0, a.1), color, mark.props.width, mark.props.opacity);
            draw_line(buf, w, h, (b.0, a.1), b, color, mark.props.width, mark.props.opacity);
            draw_line(buf, w, h, b, (a.0, b.1), color, mark.props.width, mark.props.opacity);
            draw_line(buf, w, h, (a.0, b.1), a, color, mark.props.width, mark.props.opacity);
        }
        MarkKind::Ellipse => {
            let cx = (a.0 + b.0) / 2.0;
            let cy = (a.1 + b.1) / 2.0;
            let rx = (b.0 - a.0).abs() / 2.0;
            let ry = (b.1 - a.1).abs() / 2.0;
            let steps = ((rx + ry) * 4.0).ceil() as usize + 32;
            let mut prev = (cx + rx, cy);
            for s in 1..=steps {
                let theta = std::f32::consts::TAU * s as f32 / steps as f32;
                let cur = (cx + rx * theta.cos(), cy + ry * theta.sin());
                draw_line(buf, w, h, prev, cur, color, mark.props.width, mark.props.opacity);
                prev = cur;
            }
        }
        MarkKind::Arrow { .. } => {
            draw_line(buf, w, h, a, b, color, mark.props.width, mark.props.opacity);
            let angle = (b.1 - a.1).atan2(b.0 - a.0);
            let head = mark.props.arrow_size;
            let delta = match mark.props.arrow_head {
                crate::screenshot::model::ArrowHead::Diamond => 0.5,
                _ => 0.42,
            };
            if mark.props.arrow_head != crate::screenshot::model::ArrowHead::None {
            for delta in [-delta, delta] {
                let end = (b.0 + head * (angle + std::f32::consts::PI + delta).cos(),
                           b.1 + head * (angle + std::f32::consts::PI + delta).sin());
                draw_line(buf, w, h, b, end, color, mark.props.width, mark.props.opacity);
            }
            }
        }
        MarkKind::Pen { highlighter } => {
            let width = if *highlighter { mark.props.width * 4.0 } else { mark.props.width };
            let alpha = if *highlighter { 0.35 } else { mark.props.opacity };
            draw_line(buf, w, h, a, b, color, width, alpha);
        }
        MarkKind::Text { text } => {
            // Simple bitmap glyph rendering: draw filled rectangles approximating
            // characters. A full font rasterizer is added with the annotation
            // editor's text tool in the next iteration.
            let cell = mark.props.font_size.max(8.0);
            for (row, line) in text.lines().enumerate() {
                for (col, _ch) in line.chars().enumerate() {
                    let x = a.0 as i32 + (col as f32 * cell * 0.6) as i32;
                    let y = a.1 as i32 + (row as f32 * cell * 1.2) as i32;
                    for dy in 0..(cell * 0.7) as i32 {
                        for dx in 0..(cell * 0.45) as i32 {
                            pixel_set(buf, w, h, x + dx, y + dy, color, mark.props.opacity);
                        }
                    }
                }
            }
        }
        MarkKind::Number { value } => {
            let r = mark.props.number_size / 2.0;
            draw_circle_aa(buf, w, h, a.0, a.1, r, color, mark.props.opacity);
        }
        MarkKind::Mosaic { blocks } => {
            let block = mark.props.mosaic_block.max(2) as i32;
            for &(x, y) in blocks {
                let (gx, gy) = (x - ox, y - oy);
                if gx < 0 || gy < 0 || gx as usize >= w || gy as usize >= h {
                    continue;
                }
                // Average the block, then write the flat colour back.
                let mut sum = [0u32; 3];
                let mut count = 0u32;
                for by in gy..(gy + block).min(h as i32) {
                    for bx in gx..(gx + block).min(w as i32) {
                        let i = ((by as usize) * w + bx as usize) * 4;
                        sum[0] += buf[i] as u32;
                        sum[1] += buf[i + 1] as u32;
                        sum[2] += buf[i + 2] as u32;
                        count += 1;
                    }
                }
                if count == 0 { continue; }
                let flat = [(sum[0] / count) as u8, (sum[1] / count) as u8, (sum[2] / count) as u8, 255];
                for by in gy..(gy + block).min(h as i32) {
                    for bx in gx..(gx + block).min(w as i32) {
                        pixel_set(buf, w, h, bx, by, flat, 1.0);
                    }
                }
            }
        }
    }
}

/// Encode an RGBA top-down buffer into the requested format.
pub fn encode(rgba: &[u8], width: u32, height: u32, format: ImageFormat) -> Result<Vec<u8>, String> {
    use image::{DynamicImage, ImageBuffer, Rgba, codecs::bmp::BmpEncoder, codecs::jpeg::JpegEncoder, codecs::png::PngEncoder, ImageEncoder};
    let buf = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, rgba.to_vec())
        .ok_or("invalid image buffer")?;
    let img = DynamicImage::ImageRgba8(buf);
    let mut out = Vec::new();
    match format {
        ImageFormat::Png => PngEncoder::new(&mut out).write_image(
            img.as_rgba8().unwrap().as_raw(), width, height, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?,
        ImageFormat::Jpeg => JpegEncoder::new_with_quality(&mut out, 90).write_image(
            &img.to_rgb8().into_raw(), width, height, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?,
        ImageFormat::Bmp => BmpEncoder::new(&mut out).write_image(
            img.as_rgba8().unwrap().as_raw(), width, height, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?,
    }
    Ok(out)
}

fn clipboard_dir() -> PathBuf {
    std::env::temp_dir().join("claunch2-Clipboard")
}

/// Write a screenshot to a temporary file in %TEMP%\claunch2-Clipboard.
pub fn write_temp_file(bytes: &[u8], format: &ImageFormat) -> Result<PathBuf, String> {
    let dir = clipboard_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    cleanup_old_files();
    let name = format!("claunch2-{}.{}", std::process::id(), format.extension());
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Delete stale temporary screenshot files, keeping the given one if present.
pub fn cleanup_old_files() {
    let Ok(entries) = std::fs::read_dir(clipboard_dir()) else { return };
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 3600);
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified < cutoff && meta.is_file() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Build a bottom-up 32bpp BI_RGB DIB (BITMAPINFOHEADER + pixels) for CF_DIB.
/// `bgra` must be top-down 32-bit BGRA.
pub fn build_dib(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or("bad image dimensions")?;
    if count == 0 || count > (u32::MAX as usize - 40) / 4 {
        return Err("bad image dimensions".into());
    }
    if bgra.len() != count * 4 {
        return Err("bad image buffer".into());
    }
    let bytes = 40 + count * 4;
    let mut dib = vec![0u8; bytes];
    // BITMAPINFOHEADER (40 bytes):
    dib[0..4].copy_from_slice(&40u32.to_ne_bytes()); // biSize
    dib[4..8].copy_from_slice(&(width as i32).to_ne_bytes()); // biWidth
    dib[8..12].copy_from_slice(&(height as i32).to_ne_bytes()); // biHeight (>0 = bottom-up)
    dib[12..14].copy_from_slice(&1u16.to_ne_bytes()); // biPlanes = 1
    dib[14..16].copy_from_slice(&32u16.to_ne_bytes()); // biBitCount = 32
    dib[16..20].copy_from_slice(&0u32.to_ne_bytes()); // biCompression = BI_RGB
    dib[20..24].copy_from_slice(&((count * 4) as u32).to_ne_bytes()); // biSizeImage
    let stride = width as usize * 4;
    for y in 0..height as usize {
        let src = (height as usize - 1 - y) * stride;
        let row = &mut dib[40 + y * stride..40 + (y + 1) * stride];
        row.copy_from_slice(&bgra[src..src + stride]);
        // 32bpp BI_RGB ignores alpha in some apps and treats 0 as transparent
        // in others; screenshots are always opaque.
        for px in row.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    Ok(dib)
}

/// Publish BGRA pixels (+ optional file) to the system clipboard.
/// `bgra` must be top-down 32-bit BGRA.
pub fn publish_to_clipboard(bgra: &[u8], width: u32, height: u32, file: Option<&Path>) -> Result<(), String> {
    // Screenshot copies are internal writes: suppress clipboard history capture.
    crate::platform::clipboard::suppress_internal(1500);
    unsafe {
        let dib = build_dib(bgra, width, height)?;
        let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) else {
            return Err("GlobalAlloc failed".into());
        };
        let ptr = GlobalLock(global) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
        let _ = GlobalUnlock(global);

        let mut file_global = None;
        if let Some(path) = file {
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            let dbf = 20 + wide.len() * 2; // DROPFILES header + wide path
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, dbf) else {
                let _ = GlobalFree(Some(global));
                return Err("GlobalAlloc for file failed".into());
            };
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(g));
                let _ = GlobalFree(Some(global));
                return Err("GlobalLock for file failed".into());
            }
            std::ptr::write_bytes(p, 0, dbf);
            let dw = p as *mut u32;
            *dw = 20;   // pFiles offset
            *dw.add(1) = 1; // fWide = TRUE
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p.add(20) as *mut u16, wide.len());
            let _ = GlobalUnlock(g);
            file_global = Some(g);
        }

        if !crate::platform::clipboard::open_clipboard_retry(None) {
            let _ = GlobalFree(Some(global));
            if let Some(g) = file_global {
                let _ = GlobalFree(Some(g));
            }
            return Err("clipboard is busy".into());
        }
        let _ = EmptyClipboard();
        let image_ok = SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(global.0))).is_ok();
        if !image_ok {
            let _ = GlobalFree(Some(global));
        }
        let mut file_ok = true;
        if let Some(g) = file_global {
            file_ok = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(g.0))).is_ok();
            if !file_ok {
                let _ = GlobalFree(Some(g));
            }
        }
        let _ = CloseClipboard();
        if !image_ok { return Err("cannot copy image".into()); }
        if !file_ok { return Err("cannot copy screenshot file".into()); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_header_and_rows_are_valid() {
        // 2x2 top-down BGRA: top row red, green; bottom row blue, white.
        let bgra = vec![
            0, 0, 255, 0, 0, 255, 0, 0,
            255, 0, 0, 0, 255, 255, 255, 0,
        ];
        let dib = build_dib(&bgra, 2, 2).unwrap();
        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(u32::from_ne_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_ne_bytes(dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_ne_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_ne_bytes(dib[12..14].try_into().unwrap()), 1);
        assert_eq!(u16::from_ne_bytes(dib[14..16].try_into().unwrap()), 32);
        assert_eq!(u32::from_ne_bytes(dib[16..20].try_into().unwrap()), 0);
        assert_eq!(u32::from_ne_bytes(dib[20..24].try_into().unwrap()), 16);
        // bottom row first (blue, white), then top row (red, green); alpha 255.
        assert_eq!(&dib[40..44], &[255, 0, 0, 255]);
        assert_eq!(&dib[44..48], &[255, 255, 255, 255]);
        assert_eq!(&dib[48..52], &[0, 0, 255, 255]);
        assert_eq!(&dib[52..56], &[0, 255, 0, 255]);
    }
}
