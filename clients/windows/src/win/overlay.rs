//! The overlay window: a transparent, click-through, always-on-top window over
//! the primary display that paints the session's [`Scene`] (drawings, the
//! pointer, the status pill, the ring where the agent clicked).
//!
//! - Click-through and never focused: WS_EX_LAYERED | WS_EX_TRANSPARENT |
//!   WS_EX_NOACTIVATE. Input goes to the window underneath, so nothing the
//!   user or the agent does lands on it.
//! - Out of every capture: WDA_EXCLUDEFROMCAPTURE, so the frames sent to the
//!   brain never show the agent's own marks (and the model never reads its
//!   own labels as app text).
//! - One colour is transparent (`overlay::KEY`); shapes are plain GDI, text
//!   is not antialiased so it has no fringe of that colour.
//!
//! The window lives on its own thread with a 40 ms timer: it drops what has
//! faded and repaints when the scene's version changed. Everything that
//! decides what is drawn is in `kaarya_client_core::overlay`.

use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::Instant;

use kaarya_client_core::overlay::{KEY, Prim, Rgb, SharedScene};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, Ellipse,
    FillRect, GetDC, GetStockObject, HDC, NONANTIALIASED_QUALITY, NULL_BRUSH, OUT_DEFAULT_PRECIS, PS_SOLID, Polyline,
    Rectangle, ReleaseDC, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, LWA_COLORKEY, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE,
    WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

struct State {
    scene: SharedScene,
    /// The scene version on screen now.
    painted: Option<u64>,
    size: (i32, i32),
}

/// The one overlay of this process (the window procedure reads it).
static STATE: Mutex<Option<State>> = Mutex::new(None);

pub struct Overlay {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
    /// Whether Windows keeps the window out of captures (Windows 10 2004+).
    pub excluded: bool,
}

fn rgb(c: Rgb) -> COLORREF {
    COLORREF(c.0 as u32 | (c.1 as u32) << 8 | (c.2 as u32) << 16)
}

fn px(v: f64) -> i32 {
    v.round() as i32
}

/// Paint `prims` (global pixels; the window is at 0,0 of the primary display).
unsafe fn paint(dc: HDC, size: (i32, i32), prims: &[Prim]) {
    // SAFETY (whole function): GDI calls on a memory DC this thread owns;
    // every object created here is deselected and deleted before returning.
    unsafe {
        let full = RECT {
            left: 0,
            top: 0,
            right: size.0,
            bottom: size.1,
        };
        let key = CreateSolidBrush(rgb(KEY));
        FillRect(dc, &full, key);
        let _ = DeleteObject(key.into());
        let scale = (size.1 as f64 / 1080.0).max(1.0);
        for p in prims {
            match p {
                Prim::Line { pts, color, width } => {
                    let pen = CreatePen(PS_SOLID, px(*width).max(1), rgb(*color));
                    let old = SelectObject(dc, pen.into());
                    let pts: Vec<POINT> = pts.iter().map(|(x, y)| POINT { x: px(*x), y: px(*y) }).collect();
                    let _ = Polyline(dc, &pts);
                    SelectObject(dc, old);
                    let _ = DeleteObject(pen.into());
                }
                Prim::Ellipse { rect, color, width } | Prim::Rect { rect, color, width } => {
                    let pen = CreatePen(PS_SOLID, px(*width).max(1), rgb(*color));
                    let old_pen = SelectObject(dc, pen.into());
                    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                    let (l, t, r, b) = (px(rect[0]), px(rect[1]), px(rect[0] + rect[2]), px(rect[1] + rect[3]));
                    if matches!(p, Prim::Ellipse { .. }) {
                        let _ = Ellipse(dc, l, t, r, b);
                    } else {
                        let _ = Rectangle(dc, l, t, r, b);
                    }
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    let _ = DeleteObject(pen.into());
                }
                Prim::Disc { x, y, r, color } => {
                    let pen = CreatePen(PS_SOLID, 1, rgb(*color));
                    let brush = CreateSolidBrush(rgb(*color));
                    let old_pen = SelectObject(dc, pen.into());
                    let old_brush = SelectObject(dc, brush.into());
                    let _ = Ellipse(dc, px(x - r), px(y - r), px(x + r), px(y + r));
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    let _ = DeleteObject(pen.into());
                    let _ = DeleteObject(brush.into());
                }
                Prim::Note {
                    x,
                    y,
                    text,
                    size: font_px,
                    fg,
                    bg,
                    max_w,
                    center,
                } => {
                    let mut wide: Vec<u16> = text.encode_utf16().collect();
                    if wide.is_empty() {
                        continue;
                    }
                    let font = CreateFontW(
                        -px(*font_px as f64 * scale),
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        NONANTIALIASED_QUALITY,
                        0,
                        w!("Segoe UI"),
                    );
                    let old_font = SelectObject(dc, font.into());
                    let mut m = RECT {
                        left: 0,
                        top: 0,
                        right: px(max_w * scale),
                        bottom: 0,
                    };
                    DrawTextW(dc, &mut wide, &mut m, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
                    let (tw, th) = (m.right - m.left, m.bottom - m.top);
                    let (pad_x, pad_y) = (px(12.0 * scale), px(7.0 * scale));
                    let (bw, bh) = (tw + 2 * pad_x, th + 2 * pad_y);
                    let (mut left, mut top) = if *center {
                        (px(*x) - bw / 2, px(*y) - bh / 2)
                    } else {
                        (px(*x), px(*y))
                    };
                    // Keep the whole note on the screen.
                    left = left.min(size.0 - bw - 4).max(4);
                    top = top.min(size.1 - bh - 4).max(4);
                    let pen = CreatePen(PS_SOLID, 1, rgb(*bg));
                    let brush = CreateSolidBrush(rgb(*bg));
                    let old_pen = SelectObject(dc, pen.into());
                    let old_brush = SelectObject(dc, brush.into());
                    let radius = px(14.0 * scale);
                    let _ = RoundRect(dc, left, top, left + bw, top + bh, radius, radius);
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    let _ = DeleteObject(pen.into());
                    let _ = DeleteObject(brush.into());
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, rgb(*fg));
                    let mut at = RECT {
                        left: left + pad_x,
                        top: top + pad_y,
                        right: left + pad_x + tw,
                        bottom: top + pad_y + th,
                    };
                    let mut format = DT_WORDBREAK | DT_NOPREFIX;
                    if *center {
                        format |= DT_CENTER;
                    }
                    DrawTextW(dc, &mut wide, &mut at, format);
                    SelectObject(dc, old_font);
                    let _ = DeleteObject(font.into());
                }
            }
        }
    }
}

/// Expire, and repaint when the scene changed.
fn tick(hwnd: HWND) {
    let Ok(mut guard) = STATE.lock() else { return };
    let Some(state) = guard.as_mut() else { return };
    let (version, prims) = {
        let Ok(mut scene) = state.scene.lock() else { return };
        scene.expire(Instant::now());
        if state.painted == Some(scene.version) {
            return;
        }
        (scene.version, scene.prims())
    };
    let size = state.size;
    // SAFETY: the window's own DC and a memory DC, on the window's thread;
    // each is released or deleted below.
    unsafe {
        let screen = GetDC(Some(hwnd));
        if screen.is_invalid() {
            return;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, size.0, size.1);
        let old = SelectObject(mem, bitmap.into());
        paint(mem, size, &prims);
        let _ = BitBlt(screen, 0, 0, size.0, size.1, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(Some(hwnd), screen);
    }
    state.painted = Some(version);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            tick(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: this thread's own window.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: the default handling of a message for this window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Create the window on this thread. Returns it and whether it is excluded from captures.
fn create(in_capture: bool) -> Result<(HWND, bool, (i32, i32)), String> {
    // SAFETY: window creation on the thread that then runs its message loop.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| format!("overlay: module: {e}"))?;
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: w!("KaaryaOverlay"),
            ..Default::default()
        };
        // Fails when the class is already registered (a second overlay in
        // this process): creating the window is what has to work.
        RegisterClassW(&class);
        let size = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("KaaryaOverlay"),
            w!("Kaarya overlay"),
            WS_POPUP,
            0,
            0,
            size.0,
            size.1,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|e| format!("overlay: window: {e}"))?;
        SetLayeredWindowAttributes(hwnd, rgb(KEY), 0, LWA_COLORKEY).map_err(|e| format!("overlay: colour key: {e}"))?;
        let excluded = !in_capture && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 40, None);
        Ok((hwnd, excluded, size))
    }
}

impl Overlay {
    /// Start the overlay for `scene`. `in_capture`: leave the window visible
    /// to screen captures (tests; the model would then see its own marks).
    /// Call `win::init` first.
    pub fn start(scene: SharedScene, in_capture: bool) -> Result<Overlay, String> {
        if STATE.lock().map_err(|_| "overlay: state")?.is_some() {
            return Err("overlay: already running in this process".into());
        }
        let (tx, rx) = channel();
        let thread = std::thread::spawn(move || {
            let created = create(in_capture);
            let ok = created.is_ok();
            let _ = tx.send(created.map(|(hwnd, excluded, size)| (hwnd.0 as isize, excluded, size)));
            if !ok {
                return;
            }
            let mut msg = MSG::default();
            // SAFETY: this thread's message loop; it ends on WM_QUIT (0) or an error (-1).
            unsafe {
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    DispatchMessageW(&msg);
                }
            }
        });
        let (hwnd, excluded, size) = rx
            .recv()
            .map_err(|_| "overlay: the window thread stopped".to_string())??;
        if let Ok(mut s) = scene.lock() {
            s.screen = [0.0, 0.0, size.0 as f64, size.1 as f64];
            s.version += 1;
        }
        *STATE.lock().map_err(|_| "overlay: state")? = Some(State {
            scene,
            painted: None,
            size,
        });
        Ok(Overlay {
            hwnd,
            thread: Some(thread),
            excluded,
        })
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: posts to this overlay's own window; its thread destroys it and ends.
        let _ = unsafe { PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Ok(mut s) = STATE.lock() {
            *s = None;
        }
    }
}
