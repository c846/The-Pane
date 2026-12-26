//! Hiding the mouse pointer while the controller is in use (gamepad.rs).
//!
//! The pointer is hidden everywhere, over every app, by swapping each of
//! Windows' standard pointers for a blank one; `show` reloads the user's own
//! pointer scheme. That swap outlives The Pane, so the pointers are also put
//! back whenever it quits, and at startup (in case it last ended without
//! getting the chance).
//!
//! gamepad.rs hides it when a press goes to the pane or the on-screen
//! keyboard, and shows it again when the real mouse moves (`watch`) or mouse
//! mode moves the pointer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CopyIcon, CreateCursor, DestroyCursor, GetCursorPos, SetSystemCursor, SystemParametersInfoW, OCR_APPSTARTING,
    OCR_CROSS, OCR_HAND, OCR_HELP, OCR_IBEAM, OCR_NO, OCR_NORMAL, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS,
    OCR_SIZENWSE, OCR_SIZEWE, OCR_UP, OCR_WAIT, SPI_SETCURSORS,
};

const POINTERS: [u32; 14] = [
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_HAND,
    OCR_WAIT,
    OCR_APPSTARTING,
    OCR_CROSS,
    OCR_HELP,
    OCR_NO,
    OCR_UP,
    OCR_SIZEALL,
    OCR_SIZENS,
    OCR_SIZEWE,
    OCR_SIZENWSE,
    OCR_SIZENESW,
];

static HIDDEN: AtomicBool = AtomicBool::new(false);
/// Where the pointer was when it was hidden: if it's anywhere else, the real
/// mouse moved.
static HIDDEN_AT: Mutex<(i32, i32)> = Mutex::new((0, 0));

fn position() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

pub fn hide() {
    if HIDDEN.swap(true, Ordering::SeqCst) {
        return;
    }
    *HIDDEN_AT.lock().unwrap() = position();
    unsafe {
        // 32x32, every pixel see-through: AND mask all ones, XOR mask all zeros.
        let and = [0xFFu8; 32 * 32 / 8];
        let xor = [0u8; 32 * 32 / 8];
        let blank = CreateCursor(std::ptr::null_mut(), 0, 0, 32, 32, and.as_ptr().cast(), xor.as_ptr().cast());
        if blank.is_null() {
            HIDDEN.store(false, Ordering::SeqCst);
            return;
        }
        // SetSystemCursor takes ownership of (and destroys) what it's given,
        // so each pointer gets a copy.
        for id in POINTERS {
            SetSystemCursor(CopyIcon(blank), id);
        }
        DestroyCursor(blank);
    }
}

pub fn show() {
    if HIDDEN.swap(false, Ordering::SeqCst) {
        restore();
    }
}

/// Reload the user's pointers, whatever state they're in.
pub fn restore() {
    unsafe {
        SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0);
    }
}

/// Called every poll: show the pointer again if the real mouse moved it.
pub fn watch() {
    if HIDDEN.load(Ordering::SeqCst) && position() != *HIDDEN_AT.lock().unwrap() {
        show();
    }
}
