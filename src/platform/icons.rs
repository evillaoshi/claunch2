use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDC, GetDIBits, GetObjectW, HGDIOBJ, HBITMAP, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGetFileInfoW, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

/// Load a high-resolution shell icon. `IShellItemImageFactory` gives us a 64px
/// (or larger) ARGB bitmap instead of the 32px HICON returned by the old
/// SHGetFileInfo path, which was being upscaled by DPI and looked blurry.
pub fn load_icon(path: &Path) -> Option<Arc<RenderImage>> {
    if !path.exists() {
        return None;
    }

    if let Some(image) = load_icon_from_factory(path) {
        return Some(image);
    }

    load_icon_from_hicon(path)
}

fn load_icon_from_factory(path: &Path) -> Option<Arc<RenderImage>> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&windows::Win32::System::Com::IBindCtx>) }.ok()?;
    let bitmap = unsafe {
        factory.GetImage(SIZE { cx: 64, cy: 64 }, SIIGBF_ICONONLY)
    }
    .ok()?;

    hbitmap_to_image(bitmap, false)
}

fn load_icon_from_hicon(path: &Path) -> Option<Arc<RenderImage>> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if result == 0 || info.hIcon.is_invalid() {
        return None;
    }

    let image = hicon_to_image(info.hIcon);
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    image
}

fn hbitmap_to_image(bitmap: HBITMAP, allow_opaque_without_alpha: bool) -> Option<Arc<RenderImage>> {
    unsafe {
        let mut info = BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(bitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut info as *mut _ as *mut _),
        );
        if got == 0 {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            return None;
        }

        let width = info.bmWidth.max(1);
        let height = info.bmHeight.max(1);
        let mut pixels = vec![0u8; (width * height * 4) as usize];

        let screen_dc = GetDC(None);
        let memory_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bitmap_info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let lines = GetDIBits(
            memory_dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut bitmap_info,
            DIB_RGB_COLORS,
        );

        let _ = DeleteDC(memory_dc);
        let _ = ReleaseDC(None, screen_dc);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));

        if lines == 0 {
            return None;
        }

        if pixels.chunks_exact(4).all(|pixel| pixel[3] == 0) {
            if !allow_opaque_without_alpha {
                // The shell image factory returned a bitmap without alpha;
                // fall back to the HICON path instead of drawing a black box.
                return None;
            }
            for pixel in pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }

        let buffer = RgbaImage::from_raw(width as u32, height as u32, pixels)?;
        let frame = Frame::new(buffer);
        Some(Arc::new(RenderImage::new(smallvec::smallvec![frame])))
    }
}

fn hicon_to_image(icon: HICON) -> Option<Arc<RenderImage>> {
    unsafe {
        let mut icon_info = ICONINFO::default();
        if GetIconInfo(icon, &mut icon_info).is_err() {
            return None;
        }

        let color_bitmap = icon_info.hbmColor;
        let mask_bitmap = icon_info.hbmMask;
        if color_bitmap.is_invalid() {
            if !mask_bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(mask_bitmap.0));
            }
            return None;
        }

        let image = hbitmap_to_image(color_bitmap, true);
        if !mask_bitmap.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(mask_bitmap.0));
        }
        image
    }
}
