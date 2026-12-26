//! The drawn pointer: the user's own Windows arrow, in the size Windows draws it.
use std::{mem::size_of, ptr::null, ptr::null_mut};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Registry::*},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
};
const KEY: *const u16 = w!("Control Panel\\Cursors");
/// Side in pixels. The setting is for 100% scaling, and Windows scales it per screen.
pub unsafe fn side(x: i32, y: i32) -> i32 {
    let (mut base, mut n) = (32u32, 4u32);
    RegGetValueW(
        HKEY_CURRENT_USER,
        KEY,
        w!("CursorBaseSize"),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut base as *mut u32).cast(),
        &mut n,
    );
    let (mut dpi, mut same) = (96, 96);
    let screen = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    (base.clamp(16, 512) * dpi / 96) as i32
}
unsafe fn load(side: i32) -> HCURSOR {
    let mut path = [0u16; 520];
    let mut n = size_of::<[u16; 520]>() as u32;
    let known = RegGetValueW(
        HKEY_CURRENT_USER,
        KEY,
        w!("Arrow"),
        RRF_RT_REG_SZ,
        null_mut(),
        path.as_mut_ptr().cast(),
        &mut n,
    ) == 0
        && path[0] != 0;
    if known {
        let c = LoadImageW(
            null_mut(),
            path.as_ptr(),
            IMAGE_CURSOR,
            side,
            side,
            LR_LOADFROMFILE,
        );
        if !c.is_null() {
            return c;
        }
    }
    // No file is set for the standard arrow.
    CopyImage(
        LoadCursorW(null_mut(), IDC_ARROW),
        IMAGE_CURSOR,
        side,
        side,
        0,
    )
}
/// Pixels with their transparency, and the point that clicks.
unsafe fn image(side: i32) -> Option<(Vec<u32>, (i32, i32))> {
    let cursor = load(side);
    if cursor.is_null() {
        return None;
    }
    let mut info = ICONINFO::default();
    let mut hot = (0, 0);
    if GetIconInfo(cursor, &mut info) != 0 {
        hot = (info.xHotspot as i32, info.yHotspot as i32);
        DeleteObject(info.hbmMask);
        DeleteObject(info.hbmColor);
    }
    let out = on_bitmap(side, |dc, bits| {
        // Drawn on black and on white, the difference is the transparency. That works
        // for old and new pointer files alike.
        let mut draw = |back: u32| {
            bits.fill(back);
            DrawIconEx(dc, 0, 0, cursor, side, side, 0, null_mut(), DI_NORMAL);
            GdiFlush();
            bits.to_vec()
        };
        let (black, white) = (draw(0), draw(0x00ffffff));
        black
            .iter()
            .zip(&white)
            .map(|(b, w)| {
                let see = (w >> 8 & 0xff).saturating_sub(b >> 8 & 0xff);
                b & 0x00ffffff | (255 - see) << 24
            })
            .collect()
    });
    DestroyCursor(cursor);
    Some((out?, hot))
}
unsafe fn on_bitmap<R>(side: i32, f: impl FnOnce(HDC, &mut [u32]) -> R) -> Option<R> {
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = side;
    info.bmiHeader.biHeight = -side;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let dc = CreateCompatibleDC(null_mut());
    let mut bits = null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let out = (!bitmap.is_null() && !bits.is_null()).then(|| {
        let old = SelectObject(dc, bitmap);
        let out = f(
            dc,
            std::slice::from_raw_parts_mut(bits.cast(), (side * side) as usize),
        );
        SelectObject(dc, old);
        out
    });
    DeleteObject(bitmap);
    DeleteDC(dc);
    out
}
/// Put the arrow in the window. Returns the point that clicks.
pub unsafe fn paint(h: HWND, side: i32) -> (i32, i32) {
    let Some((pixels, hot)) = image(side) else {
        return (0, 0);
    };
    on_bitmap(side, |dc, bits| {
        bits.copy_from_slice(&pixels);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as _,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as _,
        };
        UpdateLayeredWindow(
            h,
            null_mut(),
            null(),
            &SIZE { cx: side, cy: side },
            dc,
            &POINT::default(),
            0,
            &blend,
            ULW_ALPHA,
        )
    });
    hot
}
pub unsafe fn window(remote: bool) -> HWND {
    let i = GetModuleHandleW(null());
    let class = w!("ScreenRemoteHelper.Pointer");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: i,
        lpszClassName: class,
        ..Default::default()
    });
    let h = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class,
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        i,
        null(),
    );
    if remote {
        in_stream(h, false);
    }
    h
}
/// The remote person normally sees a pointer that Parsec draws, and must not see two.
/// Parsec stops drawing it when it thinks that this PC hides its pointer.
pub unsafe fn in_stream(h: HWND, visible: bool) {
    SetWindowDisplayAffinity(
        h,
        if visible {
            WDA_NONE
        } else {
            WDA_EXCLUDEFROMCAPTURE
        },
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draws_the_real_arrow() {
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let side = side(0, 0);
            let (pixels, hot) = image(side).unwrap();
            let clear = pixels.iter().filter(|p| *p >> 24 == 0).count();
            let solid = pixels.iter().filter(|p| *p >> 24 == 255).count();
            println!("side {side} hot {hot:?} clear {clear} solid {solid}");
            assert!(clear > pixels.len() / 3 && solid > pixels.len() / 20);
            assert!(hot.0 < side && hot.1 < side);
            // Colors are already multiplied by the transparency, as Windows wants them.
            assert!(pixels
                .iter()
                .all(|p| (0..3).all(|c| p >> (c * 8) & 0xff <= p >> 24)));
            if let Some(out) = std::env::var_os("ARROW_OUT") {
                let raw: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
                std::fs::write(out, raw).unwrap();
            }
            let h = window(true);
            assert_eq!(paint(h, side), hot);
            let (mut hidden, mut r) = (0, RECT::default());
            GetWindowDisplayAffinity(h, &mut hidden);
            GetWindowRect(h, &mut r);
            let mut shown = 1;
            in_stream(h, true);
            GetWindowDisplayAffinity(h, &mut shown);
            assert_eq!(shown, WDA_NONE);
            DestroyWindow(h);
            assert_eq!(
                (hidden, r.right - r.left),
                (WDA_EXCLUDEFROMCAPTURE, side),
                "Parsec must not see it"
            );
        }
    }
}
