//! Xbox (XInput) controllers, read on a thread of their own.
//!
//! Wherever focus is, even in a game:
//! - Guide, or View + Menu together: like Home (keyboard.rs). A tap opens or
//!   closes the pane (or closes the overview); holding HOLD_MS shows the
//!   desktop. Guide only works if Windows lets us read it (see GuideReader),
//!   and Game Bar normally takes it: turn off "Open Xbox Game Bar using this
//!   button on a controller" in Settings > Gaming > Game Bar.
//! - Hold View and tap RB / LB: the window switcher (like Alt+Space), moving
//!   on (or back) with each tap. Let go of View to switch, B cancels, Y turns
//!   it into the overview.
//! - View + left stick click: turns mouse mode on or off (the controller
//!   rumbles once for on, twice for off). In mouse mode, while the pane is
//!   closed, the controller works the mouse in any app: left stick moves the
//!   cursor, right stick scrolls, A / RT left-click (hold to drag), X / LT
//!   right-click, B is Esc, and the D-pad sends the arrow keys. Y shows
//!   the floating keyboard (osk.rs) for typing into the app in front;
//!   while it shows, the D-pad, A, B, X, LB and RB are the keyboard's
//!   (keyboard.js) and only the triggers click.
//!
//! While the pane (or the overview) is open, every other press is The
//! Pane's: it goes to the pane window as a "pad" event (see PadAction) and
//! the page decides what it does (pad.js), as do A and X being let go and
//! the triggers (which move sliders).
//! While it's closed, presses are left to the app in front. (XInput can't
//! hide input from other apps: they still see the presses either way.)
//!
//! Checking an empty controller slot is slow in XInput, so connected
//! controllers are read every POLL_MS and empty slots only every RESCAN_MS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::Input::XboxController::{
    XInputGetState, XInputSetState, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
    XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP,
    XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB, XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_START,
    XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION,
};

use crate::keyboard::OUR_INPUT;
use crate::pane::{self, Glance};

use crate::{cursor, osk, switcher};

/// XInput supports four controllers.
const SLOTS: u32 = 4;
const POLL_MS: u64 = 16;
/// While no controller is connected, this is also the poll interval.
const RESCAN_MS: u64 = 2_000;
/// Same as the Home key (keyboard.rs): held this long, show the desktop.
const HOLD_MS: u128 = 450;
/// Holding a direction (or a trigger, for volume) repeats it: first after
/// REPEAT_DELAY_MS, then every REPEAT_EVERY_MS.
const REPEAT_DELAY_MS: u128 = 400;
const REPEAT_EVERY_MS: u128 = 90;
/// How far the left stick must be pushed to count as a direction (of 32767).
const STICK_THRESHOLD: i32 = 16_000;
/// Stick movement inside this is ignored in mouse mode (XInput's own
/// recommended dead zone for the left stick).
const STICK_DEADZONE: f32 = 7_849.0;
/// A trigger pulled this far (of 255) counts as pressed.
const TRIGGER_THRESHOLD: u8 = 100;
/// Mouse mode: cursor speed with the stick all the way over, in pixels per
/// poll, and scroll speed in wheel units per poll (120 = one notch).
const CURSOR_MAX: f32 = 22.0;
const SCROLL_MAX: f32 = 40.0;
const ERROR_SUCCESS: u32 = 0;

// Buttons, as bits of one u32: XInput's own (wButtons), plus Guide (only
// reported by XInputGetStateEx, see GuideReader) and the triggers.
const DPAD_UP: u32 = XINPUT_GAMEPAD_DPAD_UP as u32;
const DPAD_DOWN: u32 = XINPUT_GAMEPAD_DPAD_DOWN as u32;
const DPAD_LEFT: u32 = XINPUT_GAMEPAD_DPAD_LEFT as u32;
const DPAD_RIGHT: u32 = XINPUT_GAMEPAD_DPAD_RIGHT as u32;
const MENU: u32 = XINPUT_GAMEPAD_START as u32;
const VIEW: u32 = XINPUT_GAMEPAD_BACK as u32;
const LS_CLICK: u32 = XINPUT_GAMEPAD_LEFT_THUMB as u32;
const LB: u32 = XINPUT_GAMEPAD_LEFT_SHOULDER as u32;
const RB: u32 = XINPUT_GAMEPAD_RIGHT_SHOULDER as u32;
const GUIDE: u32 = 0x0400;
const A: u32 = XINPUT_GAMEPAD_A as u32;
const B: u32 = XINPUT_GAMEPAD_B as u32;
const X: u32 = XINPUT_GAMEPAD_X as u32;
const Y: u32 = XINPUT_GAMEPAD_Y as u32;
const LT: u32 = 1 << 16;
const RT: u32 = 1 << 17;
const COMBO: u32 = VIEW | MENU;
const DPAD: [u32; 4] = [DPAD_UP, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT];

/// Mouse mode is on (see the top of this file).
static MOUSE_MODE: AtomicBool = AtomicBool::new(false);

/// What a press means, sent to the pane window as the "pad" event's payload.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum PadAction {
    Up,
    Down,
    Left,
    Right,
    /// A.
    Accept,
    /// B.
    Back,
    /// X.
    Context,
    /// Y.
    Options,
    /// LB.
    PrevTab,
    /// RB.
    NextTab,
    /// A let go (pad.js: a widget held with A moves with the stick).
    AcceptUp,
    /// X let go (pad.js: a widget held with X resizes with the stick).
    ContextUp,
    /// LT / RT (repeating while held): sliders.
    LeftTrigger,
    RightTrigger,
}

const BUTTON_ACTIONS: [(u32, PadAction); 6] = [
    (A, PadAction::Accept),
    (B, PadAction::Back),
    (X, PadAction::Context),
    (Y, PadAction::Options),
    (LB, PadAction::PrevTab),
    (RB, PadAction::NextTab),
];

const DIR_ACTIONS: [(u32, PadAction); 4] = [
    (DPAD_UP, PadAction::Up),
    (DPAD_DOWN, PadAction::Down),
    (DPAD_LEFT, PadAction::Left),
    (DPAD_RIGHT, PadAction::Right),
];

type GetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// Reads a controller's state, Guide button included when possible: the
/// public XInputGetState never reports Guide, but the undocumented
/// XInputGetStateEx (only exported by ordinal, 100, from xinput1_4.dll)
/// does, in the same struct. If it's missing, the public one is used.
struct GuideReader {
    get_state: GetStateFn,
}

impl GuideReader {
    fn new() -> Self {
        let ex = unsafe {
            let name: Vec<u16> = "xinput1_4.dll\0".encode_utf16().collect();
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() {
                None
            } else {
                // A "name" below 0x10000 is an ordinal.
                GetProcAddress(module, 100usize as *const u8)
                    .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, GetStateFn>(f))
            }
        };
        crate::debug_log::log(format!("gamepad: Guide button readable: {}", ex.is_some()));
        GuideReader { get_state: ex.unwrap_or(XInputGetState) }
    }

    fn read(&self, slot: u32) -> Option<XINPUT_STATE> {
        let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
        (unsafe { (self.get_state)(slot, &mut state) } == ERROR_SUCCESS).then_some(state)
    }
}

/// Repeats whichever one of a set of buttons is held: true on the press,
/// then after REPEAT_DELAY_MS, then every REPEAT_EVERY_MS.
#[derive(Default)]
struct Repeater {
    /// The button held, when it went down, and when it last fired.
    held: Option<(u32, Instant, Instant)>,
}

impl Repeater {
    /// `button` is the one held now, if any.
    fn tick(&mut self, button: Option<u32>) -> bool {
        let now = Instant::now();
        match (button, self.held) {
            (None, _) => {
                self.held = None;
                false
            }
            (Some(b), Some((held, first, last))) if b == held => {
                let due = now.duration_since(first).as_millis() >= REPEAT_DELAY_MS
                    && now.duration_since(last).as_millis() >= REPEAT_EVERY_MS;
                if due {
                    self.held = Some((held, first, now));
                }
                due
            }
            (Some(b), _) => {
                self.held = Some((b, now, now));
                true
            }
        }
    }
}

/// One controller slot.
#[derive(Default)]
struct Pad {
    connected: bool,
    /// Buttons down last poll.
    buttons: u32,
    /// The "open the pane" press (Guide, or View + Menu) in progress: when it
    /// started. None once it has been handled.
    toggle_since: Option<Instant>,
    /// From a toggle press until all its buttons are let go, so the press is
    /// handled only once.
    toggle_down: bool,
    /// View is being held for the window switcher.
    switching: bool,
    /// Pane navigation: directions, with the left stick as the D-pad.
    nav: Repeater,
    /// The triggers, repeating while held.
    triggers: Repeater,
    /// Mouse mode's arrow keys.
    arrows: Repeater,
    /// Mouse mode: cursor and scroll movement not sent yet (under a pixel,
    /// or a wheel unit).
    cursor_rest: (f32, f32),
    scroll_rest: (f32, f32),
    /// Mouse mode: buttons held down.
    left_down: bool,
    right_down: bool,
}

pub fn start(app: AppHandle) {
    thread::spawn(move || {
        let reader = GuideReader::new();
        let mut pads: [Pad; SLOTS as usize] = Default::default();
        let mut last_scan: Option<Instant> = None;
        loop {
            let rescan = last_scan.is_none_or(|t| t.elapsed() >= Duration::from_millis(RESCAN_MS));
            if rescan {
                last_scan = Some(Instant::now());
            }
            // The real mouse moved: show its pointer again.
            cursor::watch();
            let mut any = false;
            for (slot, pad) in pads.iter_mut().enumerate() {
                if !pad.connected && !rescan {
                    continue;
                }
                match reader.read(slot as u32) {
                    Some(state) => {
                        if !pad.connected {
                            crate::debug_log::log(format!("gamepad: controller {slot} connected"));
                        }
                        pad.connected = true;
                        any = true;
                        update(&app, slot as u32, pad, &state);
                    }
                    None => {
                        if pad.connected {
                            crate::debug_log::log(format!("gamepad: controller {slot} disconnected"));
                            release_mouse(pad);
                        }
                        *pad = Pad::default();
                    }
                }
            }
            thread::sleep(Duration::from_millis(if any { POLL_MS } else { RESCAN_MS }));
        }
    });
}

/// The buttons down, triggers included.
fn buttons(state: &XINPUT_STATE) -> u32 {
    let g = &state.Gamepad;
    let mut b = g.wButtons as u32;
    if g.bLeftTrigger >= TRIGGER_THRESHOLD {
        b |= LT;
    }
    if g.bRightTrigger >= TRIGGER_THRESHOLD {
        b |= RT;
    }
    b
}

/// The left stick, pushed past STICK_THRESHOLD, as a D-pad button.
fn stick_dir(state: &XINPUT_STATE) -> u32 {
    let (x, y) = (state.Gamepad.sThumbLX as i32, state.Gamepad.sThumbLY as i32);
    // Only the axis pushed furthest counts, so diagonals don't jitter.
    if x.abs() >= STICK_THRESHOLD && x.abs() >= y.abs() {
        if x > 0 { DPAD_RIGHT } else { DPAD_LEFT }
    } else if y.abs() >= STICK_THRESHOLD {
        if y > 0 { DPAD_UP } else { DPAD_DOWN }
    } else {
        0
    }
}

/// The first of `options` that's in `buttons`.
fn first_of(buttons: u32, options: &[u32]) -> Option<u32> {
    options.iter().copied().find(|b| buttons & b != 0)
}

fn update(app: &AppHandle, slot: u32, pad: &mut Pad, state: &XINPUT_STATE) {
    let now = buttons(state);
    let pressed = now & !pad.buttons;
    let released = pad.buttons & !now;
    pad.buttons = now;
    let overview = switcher::OVERVIEW.load(Ordering::SeqCst);

    // ---- The window switcher: hold View, tap RB / LB.
    if pad.switching {
        if !pane::is_glancing(Glance::Switcher) {
            // Closed some other way (or turned into the overview).
            pad.switching = false;
        } else if now & VIEW == 0 {
            pad.switching = false;
            switcher::finish(app);
        } else if pressed & B != 0 {
            pad.switching = false;
            switcher::cancel(app);
        } else if pressed & Y != 0 {
            pad.switching = false;
            switcher::overview(app);
        } else if pressed & (RB | LB) != 0 {
            switcher::step(app, pressed & LB != 0);
        }
        return;
    }
    if now & VIEW != 0 && pressed & (RB | LB) != 0 && !pane::is_open() && !overview {
        release_mouse(pad);
        switcher::start(app, pressed & LB != 0);
        pad.switching = pane::is_glancing(Glance::Switcher);
        return;
    }

    // ---- Guide, or View + Menu: tap toggles the pane, hold shows the desktop.
    let toggle_held = now & GUIDE != 0 || now & COMBO == COMBO;
    if toggle_held && !pad.toggle_down {
        pad.toggle_down = true;
        pad.toggle_since = Some(Instant::now());
        release_mouse(pad);
    }
    if let Some(since) = pad.toggle_since {
        if since.elapsed().as_millis() >= HOLD_MS {
            pad.toggle_since = None;
            switcher::close_overview(app);
            switcher::minimize_or_restore_all(app);
        } else if !toggle_held {
            pad.toggle_since = None;
            toggle(app);
        }
    }
    if pad.toggle_down {
        // Wait until every button of the press is let go.
        if now & (GUIDE | COMBO) == 0 {
            pad.toggle_down = false;
        }
        return;
    }

    // ---- View + left stick click: mouse mode on or off.
    if now & VIEW != 0 && pressed & LS_CLICK != 0 {
        let on = !MOUSE_MODE.fetch_xor(true, Ordering::SeqCst);
        crate::debug_log::log(format!("gamepad: mouse mode {}", if on { "on" } else { "off" }));
        release_mouse(pad);
        rumble(slot, if on { 1 } else { 2 });
        return;
    }

    // ---- The pane, or the overview, is open: presses are The Pane's.
    if pane::is_open() || overview {
        release_mouse(pad);
        osk::hide(app);
        // Using the controller here: no mouse pointer (until the mouse moves).
        if pressed != 0 || first_of(now | stick_dir(state), &DPAD).is_some() {
            cursor::hide();
        }
        for (bit, action) in BUTTON_ACTIONS {
            if pressed & bit != 0 {
                send(app, action);
            }
        }
        let dirs = now | stick_dir(state);
        if let Some(dir) = first_of(dirs, &DPAD) {
            if pad.nav.tick(Some(dir)) {
                let action = DIR_ACTIONS.iter().find(|(b, _)| *b == dir).unwrap().1;
                send(app, action);
            }
        } else {
            pad.nav.tick(None);
        }
        if released & A != 0 {
            send(app, PadAction::AcceptUp);
        }
        if released & X != 0 {
            send(app, PadAction::ContextUp);
        }
        let trigger = if pane::is_open() { first_of(now, &[LT, RT]) } else { None };
        if pad.triggers.tick(trigger) {
            send(app, if trigger == Some(RT) { PadAction::RightTrigger } else { PadAction::LeftTrigger });
        }
        return;
    }
    pad.nav.tick(None);
    pad.triggers.tick(None);

    if MOUSE_MODE.load(Ordering::SeqCst) {
        mouse(app, pad, now, pressed, state);
    } else {
        osk::hide(app);
    }
}

/// Mouse mode (see the top of this file), while the pane is closed.
fn mouse(app: &AppHandle, pad: &mut Pad, now: u32, pressed: u32, state: &XINPUT_STATE) {
    let g = &state.Gamepad;

    // Y: the on-screen keyboard (osk.rs), for typing into the app in front.
    // (Once it shows, Y is its space bar and B closes it.)
    let typing = osk::is_visible();
    if pressed & Y != 0 && !typing {
        osk::show(app);
        return;
    }

    // Left stick: the cursor (or, while the keyboard shows, its keys: see
    // below). Right stick: scrolling.
    if !typing {
        let (dx, dy) = stick_speed(g.sThumbLX, g.sThumbLY, CURSOR_MAX, &mut pad.cursor_rest);
        if dx != 0 || dy != 0 {
            // The stick's up is the screen's down.
            cursor::show();
            mouse_input(MOUSEEVENTF_MOVE, dx, -dy, 0);
        }
    }
    let (sx, sy) = stick_speed(g.sThumbRX, g.sThumbRY, SCROLL_MAX, &mut pad.scroll_rest);
    if sy != 0 {
        mouse_input(MOUSEEVENTF_WHEEL, 0, 0, sy as u32);
    }
    if sx != 0 {
        mouse_input(MOUSEEVENTF_HWHEEL, 0, 0, sx as u32);
    }

    // A / RT: left button. X / LT: right button. Held for as long as they are.
    // (While the keyboard is showing, A and X are its own, so only the
    // triggers click.)
    let (left_buttons, right_buttons) = if typing { (RT, LT) } else { (A | RT, X | LT) };
    let left = now & left_buttons != 0;
    if left != pad.left_down {
        pad.left_down = left;
        cursor::show();
        mouse_input(if left { MOUSEEVENTF_LEFTDOWN } else { MOUSEEVENTF_LEFTUP }, 0, 0, 0);
    }
    let right = now & right_buttons != 0;
    if right != pad.right_down {
        pad.right_down = right;
        cursor::show();
        mouse_input(if right { MOUSEEVENTF_RIGHTDOWN } else { MOUSEEVENTF_RIGHTUP }, 0, 0, 0);
    }

    if typing {
        // The keyboard's page picks keys with the D-pad or left stick; A
        // types, B closes, X deletes, Y is space, LB / RB move the text
        // cursor (keyboard.js). No mouse pointer meanwhile.
        let dir = first_of(now | stick_dir(state), &DPAD);
        if pressed & !(LT | RT) != 0 || dir.is_some() {
            cursor::hide();
        }
        for (bit, action) in BUTTON_ACTIONS {
            if pressed & bit != 0 {
                osk::pad(app, action);
            }
        }
        if pad.arrows.tick(dir) {
            osk::pad(app, DIR_ACTIONS.iter().find(|(b, _)| Some(*b) == dir).unwrap().1);
        }
        return;
    }

    if pressed & B != 0 {
        tap_key(VK_ESCAPE);
    }
    // The D-pad: the arrow keys, repeating while held.
    let dir = first_of(now, &DPAD);
    if pad.arrows.tick(dir) {
        tap_key(match dir {
            Some(DPAD_UP) => VK_UP,
            Some(DPAD_DOWN) => VK_DOWN,
            Some(DPAD_LEFT) => VK_LEFT,
            _ => VK_RIGHT,
        });
    }
}

/// How far a stick at (x, y) moves things this poll, up to `max` with it all
/// the way over. Slow near the middle (the push is squared) for precision.
/// Fractions are kept in `rest` for the next poll.
fn stick_speed(x: i16, y: i16, max: f32, rest: &mut (f32, f32)) -> (i32, i32) {
    let (x, y) = (x as f32, y as f32);
    let len = (x * x + y * y).sqrt();
    if len <= STICK_DEADZONE {
        *rest = (0.0, 0.0);
        return (0, 0);
    }
    let push = ((len - STICK_DEADZONE) / (32_767.0 - STICK_DEADZONE)).min(1.0);
    let speed = push * push * max;
    let (fx, fy) = (rest.0 + x / len * speed, rest.1 + y / len * speed);
    let (ix, iy) = (fx.trunc(), fy.trunc());
    *rest = (fx - ix, fy - iy);
    (ix as i32, iy as i32)
}

/// Let go of any mouse button mouse mode is holding down.
fn release_mouse(pad: &mut Pad) {
    if std::mem::take(&mut pad.left_down) {
        mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
    }
    if std::mem::take(&mut pad.right_down) {
        mouse_input(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
    }
}

fn mouse_input(flags: u32, dx: i32, dy: i32, data: u32) {
    unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi.dx = dx;
        input.Anonymous.mi.dy = dy;
        input.Anonymous.mi.mouseData = data;
        input.Anonymous.mi.dwFlags = flags;
        input.Anonymous.mi.dwExtraInfo = OUR_INPUT;
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

fn tap_key(vk: u16) {
    unsafe {
        let mut inputs: [INPUT; 2] = std::mem::zeroed();
        for (i, input) in inputs.iter_mut().enumerate() {
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki.wVk = vk;
            input.Anonymous.ki.dwFlags = if i == 1 { KEYEVENTF_KEYUP } else { 0 };
            input.Anonymous.ki.dwExtraInfo = OUR_INPUT;
        }
        SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

/// Buzz controller `slot` `times` times (on its own thread, so polling
/// carries on).
fn rumble(slot: u32, times: u32) {
    thread::spawn(move || {
        for i in 0..times {
            if i > 0 {
                thread::sleep(Duration::from_millis(90));
            }
            let on = XINPUT_VIBRATION { wLeftMotorSpeed: 30_000, wRightMotorSpeed: 30_000 };
            let off = XINPUT_VIBRATION { wLeftMotorSpeed: 0, wRightMotorSpeed: 0 };
            unsafe { XInputSetState(slot, &on) };
            thread::sleep(Duration::from_millis(110));
            unsafe { XInputSetState(slot, &off) };
        }
    });
}

/// Like tapping Home (keyboard.rs): closes the overview if it's open,
/// otherwise opens or closes the pane.
fn toggle(app: &AppHandle) {
    if switcher::OVERVIEW.load(Ordering::SeqCst) {
        switcher::close_overview(app);
    } else {
        pane::toggle(app);
    }
}

fn send(app: &AppHandle, action: PadAction) {
    let _ = app.emit_to("pane", "pad", action);
}
