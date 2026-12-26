//! The floating on-screen keyboard (keyboard.html), for typing into any app
//! in the controller's mouse mode (see gamepad.rs: Y shows it; B closes it).
//!
//! Its window never takes focus, so the app being typed into keeps it, even
//! while keys are clicked with the mouse. Key presses come back from the page
//! (`osk_type`, `osk_key`) and are sent to that app with SendInput.
//! While it's showing, gamepad.rs sends it the controller's "pad" events
//! too, so keys can also be picked with the D-pad.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Emitter, Manager};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
};

use crate::keyboard::OUR_INPUT;
use crate::win;

/// The keyboard's size and distance from the bottom of the screen (CSS px).
const WIDTH: f64 = 980.0;
const HEIGHT: f64 = 330.0;
const BOTTOM_GAP: f64 = 48.0;

static VISIBLE: AtomicBool = AtomicBool::new(false);

fn hwnd(app: &AppHandle) -> Option<isize> {
    Some(app.get_webview_window("keyboard")?.hwnd().ok()?.0 as isize)
}

pub fn init(app: &AppHandle) {
    if let Some(h) = hwnd(app) {
        // Out of Alt+Space, and never takes focus (clicking it leaves the
        // app being typed into in front).
        win::make_tool_window(h, true);
        win::disable_transitions(h);
    }
}

pub fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

/// Show it along the bottom of the primary screen (re-measured each time, in
/// case the resolution or scaling changed).
pub fn show(app: &AppHandle) {
    let (Some(h), Ok(Some(m))) = (hwnd(app), app.primary_monitor()) else {
        return;
    };
    let scale = m.scale_factor();
    let (pos, size) = (m.position(), m.size());
    let w = ((WIDTH * scale) as i32).min(size.width as i32);
    let height = (HEIGHT * scale) as i32;
    let x = pos.x + (size.width as i32 - w) / 2;
    let y = pos.y + size.height as i32 - height - (BOTTOM_GAP * scale) as i32;
    VISIBLE.store(true, Ordering::SeqCst);
    let _ = app.emit_to("keyboard", "osk-shown", ());
    win::show_at_no_activate(h, x, y, w, height);
}

pub fn hide(app: &AppHandle) {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    if let Some(h) = hwnd(app) {
        win::hide(h);
    }
}

/// Pass a controller press on to the page (gamepad.rs).
pub fn pad(app: &AppHandle, action: impl serde::Serialize + Clone) {
    let _ = app.emit_to("keyboard", "pad", action);
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_KEYBOARD;
    input.Anonymous.ki.wVk = vk;
    input.Anonymous.ki.wScan = scan;
    input.Anonymous.ki.dwFlags = flags;
    input.Anonymous.ki.dwExtraInfo = OUR_INPUT;
    input
}

/// Type text into the app in front, as characters (so it doesn't matter
/// which keyboard layout is set).
#[tauri::command]
pub fn osk_type(text: String) {
    // Only while it shows: never type into whatever is in front otherwise.
    if !is_visible() {
        return;
    }
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        inputs.push(key_input(0, unit, KEYEVENTF_UNICODE));
        inputs.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    send(&inputs);
}

/// Press a named key that isn't a character.
#[tauri::command]
pub fn osk_key(key: String) {
    if !is_visible() {
        return;
    }
    let vk = match key.as_str() {
        "backspace" => VK_BACK,
        "delete" => VK_DELETE,
        "enter" => VK_RETURN,
        "tab" => VK_TAB,
        "escape" => VK_ESCAPE,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "home" => VK_HOME,
        "end" => VK_END,
        _ => return,
    };
    // The arrows and their neighbours are "extended" keys: without the flag
    // some apps read them as the number pad's.
    let extended = matches!(key.as_str(), "delete" | "left" | "right" | "up" | "down" | "home" | "end");
    let flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    send(&[key_input(vk, 0, flags), key_input(vk, 0, flags | KEYEVENTF_KEYUP)]);
}

#[tauri::command]
pub fn osk_close(app: AppHandle) {
    hide(&app);
}
