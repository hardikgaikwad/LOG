//! Dragging a window so it sticks to the cursor, across displays.
//!
//! While a drag is on, mouse moves are handled the moment Windows delivers them, before the
//! UI sees them: the window follows the cursor without waiting for a redraw. A display with
//! another scale would normally resize the window halfway across; that message is held back
//! and delivered once the window is dropped.
//!
//! Everything runs on the window's own thread, so plain cells hold the state.
//!
//! As the one place that sees messages first, it also keeps the window's role; see
//! [`win::keep_role`].

use std::cell::Cell;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::SystemServices::MK_LBUTTON;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowRect, PostMessageW, STYLESTRUCT, WM_APP, WM_DPICHANGED, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_STYLECHANGING,
};

use crate::place::Anchor;
use crate::win::{self, Hwnd};

/// Sent to ourselves after a drop: apply the scale of the display the window is on now.
const APPLY_SCALE: u32 = WM_APP + 0x54;
const SUBCLASS_ID: usize = 0x544C; // "TL"

thread_local! {
    /// From the window's top left to the cursor, in pixels, while a drag is on.
    static GRAB: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    /// The button was seen up during a drag without the UI hearing of its release.
    static LET_GO: Cell<bool> = const { Cell::new(false) };
    /// The display scale (dots per inch) the window was drawn for when the drag began.
    static DPI: Cell<u32> = const { Cell::new(0) };
}

/// Lets this module see the window's messages first. Call once, on the window's thread.
pub fn install(window: Hwnd) {
    // SAFETY: a live window of this thread and a callback with the required signature; the
    // callback removes itself when the window is destroyed.
    unsafe {
        SetWindowSubclass(window.get(), Some(on_message), SUBCLASS_ID, 0);
    }
}

/// Starts following the cursor. Returns false when Windows can't say where things are.
pub fn start(window: Hwnd) -> bool {
    let grab = win::cursor_pos()
        .zip(window.rect())
        .map(|((x, y), (left, top, ..))| (x - left, y - top));
    GRAB.set(grab);
    LET_GO.set(false);
    // SAFETY: only reads a property of our own window.
    DPI.set(unsafe { GetDpiForWindow(window.get()) });
    grab.is_some()
}

pub fn active() -> bool {
    GRAB.get().is_some()
}

/// True when the mouse button went up where the UI couldn't see it, such as under a
/// Windows security prompt.
pub fn let_go() -> bool {
    LET_GO.get()
}

/// Stops following and lets the window take on its new display's scale, growing or
/// shrinking away from the corner the pill sits in.
pub fn finish(window: Hwnd, anchor: Anchor) {
    if GRAB.take().is_some() {
        // Posted, not sent: the UI is in the middle of a frame and must finish it first.
        // SAFETY: posts a private message without pointers to our own window.
        unsafe {
            PostMessageW(
                window.get(),
                APPLY_SCALE,
                usize::from(anchor.left),
                isize::from(anchor.top),
            );
        }
    }
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match message {
        WM_MOUSEMOVE if wparam & MK_LBUTTON as usize != 0 => {
            if let (Some((dx, dy)), Some((x, y))) = (GRAB.get(), win::cursor_pos()) {
                Hwnd::from_raw(hwnd as isize).move_to(x - dx, y - dy);
                return 0;
            }
        }
        WM_MOUSEMOVE if active() => LET_GO.set(true),
        WM_DPICHANGED if active() => return 0,
        WM_STYLECHANGING if wparam as i32 == GWL_EXSTYLE => {
            // SAFETY: for this message `lparam` points to a STYLESTRUCT that Windows reads
            // back after we return.
            unsafe {
                let style = lparam as *mut STYLESTRUCT;
                (*style).styleNew = win::keep_role((*style).styleNew);
            }
        }
        APPLY_SCALE if !active() => {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: `rect` is writable and outlives both calls; the message carries the
            // same values Windows sends with WM_DPICHANGED: the scale twice, and where the
            // window should go.
            return unsafe {
                let dpi = GetDpiForWindow(hwnd);
                let was = DPI.get();
                if dpi == 0 || was == 0 || GetWindowRect(hwnd, &raw mut rect) == 0 {
                    return 0;
                }
                let scaled =
                    |v: i32| (f64::from(v) * f64::from(dpi) / f64::from(was)).round() as i32;
                let (w, h) = (
                    scaled(rect.right - rect.left),
                    scaled(rect.bottom - rect.top),
                );
                if wparam == 0 {
                    rect.left = rect.right - w;
                }
                if lparam == 0 {
                    rect.top = rect.bottom - h;
                }
                rect.right = rect.left + w;
                rect.bottom = rect.top + h;
                DefSubclassProc(
                    hwnd,
                    WM_DPICHANGED,
                    (dpi | dpi << 16) as usize,
                    (&raw const rect) as LPARAM,
                )
            };
        }
        WM_NCDESTROY => {
            GRAB.set(None);
            // SAFETY: removes this same callback from the window being destroyed.
            unsafe {
                RemoveWindowSubclass(hwnd, Some(on_message), SUBCLASS_ID);
            }
        }
        _ => {}
    }
    // SAFETY: passes the message on unchanged.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        SendMessageW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    use super::*;

    thread_local! {
        static SEEN: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    }

    /// Stands in for the window library: counts the moves and scale changes that reach it.
    unsafe extern "system" fn library(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        let (moves, scales) = SEEN.get();
        match message {
            WM_MOUSEMOVE => SEEN.set((moves + 1, scales)),
            WM_DPICHANGED => SEEN.set((moves, scales + 1)),
            _ => {}
        }
        // SAFETY: passes the message on unchanged.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn window_follows_the_cursor_and_rescales_only_after_the_drop() {
        // SAFETY: creates, uses and destroys a hidden window on this thread, with a
        // built-in class and valid arguments throughout.
        unsafe {
            let class: Vec<u16> = "Static\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                100,
                100,
                300,
                200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            let window = Hwnd::from_raw(hwnd as isize);
            SetWindowSubclass(hwnd, Some(library), 1, 0);
            install(window);
            let button = MK_LBUTTON as usize;
            let rect = [0i32; 4];

            // Not dragging: everything passes through.
            SendMessageW(hwnd, WM_MOUSEMOVE, button, 0);
            assert_eq!(SEEN.get(), (1, 0));

            assert!(start(window));
            let (dx, dy) = GRAB.get().expect("dragging");
            window.move_to(-700, 30); // something else moved it; the next move corrects it
            // The real cursor may move while this runs, so compare with it before and after.
            let before = win::cursor_pos().expect("cursor");
            SendMessageW(hwnd, WM_MOUSEMOVE, button, 0);
            let after = win::cursor_pos().expect("cursor");
            if before == after {
                let (left, top, right, bottom) = window.rect().expect("rect");
                assert_eq!((left + dx, top + dy), after);
                assert_eq!((right - left, bottom - top), (300, 200));
            }
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                120 | 120 << 16,
                rect.as_ptr() as LPARAM,
            );
            assert_eq!(SEEN.get(), (1, 0), "nothing reaches the UI mid-drag");

            // Button released somewhere else: the UI gets to see it.
            SendMessageW(hwnd, WM_MOUSEMOVE, 0, 0);
            assert_eq!(SEEN.get(), (2, 0));
            assert!(let_go());

            finish(window, Anchor::default());
            assert!(!active());
            assert_eq!(SEEN.get(), (2, 0), "the scale waits for the frame to end");
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&raw mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&raw const msg);
            }
            assert_eq!(SEEN.get().1, 1, "then it's applied once");
            DestroyWindow(hwnd);
        }
    }
}
