//! Live Steam friends: who's online, what they're playing, games that can be
//! joined, and invites, asked of the running Steam client.
//!
//! Steam keeps these only in memory, so they come from steamclient64.dll in
//! the user's own Steam folder, the library the Steam client itself uses:
//! it connects to the signed-in, running client over its local pipe, with no
//! game (so the user doesn't show as playing one) and no internet access of
//! its own. Its interfaces are undocumented C++ objects; the methods used
//! here are found by their place in each one's table of functions, as
//! published in Valve's Steamworks SDK headers (ISteamClient, ISteamFriends).
//!
//! A mistake calling into it would crash whichever process it's in, and The
//! Pane is the user's shell, so it never runs in The Pane: a second copy of
//! The Pane, started with `--steam-bridge` (the "bridge"), loads it and
//! writes what it finds as lines of JSON to its output. The Pane reads them
//! (`supervise`), and tells every window ("steam-live"). The bridge is in a
//! job object that Windows closes with The Pane, so it can never outlive it
//! (and hold its files while an update installs). It runs only while Steam
//! does: it quits when Steam does (or signs out), and The Pane starts another
//! when Steam is back. A bridge that crashes is started again, at most three
//! times for one run of Steam.

use std::ffi::{c_char, c_void, CStr};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, SetDllDirectoryW, LOAD_WITH_ALTERED_SEARCH_PATH,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use crate::steam::{self, STEAM_ID_BASE};

/// The bridge's command-line flag (see main.rs).
pub const BRIDGE_FLAG: &str = "--steam-bridge";

/// Bridge exit codes: Steam went away (or wasn't there), or its library
/// couldn't be used. Anything else is a crash.
const EXIT_STEAM_GONE: i32 = 0;
const EXIT_UNAVAILABLE: i32 = 2;

/// How often the bridge looks again, and says it's still there.
const POLL: Duration = Duration::from_secs(1);
const HEARTBEAT: Duration = Duration::from_secs(10);
/// How often The Pane checks whether Steam is running.
const WATCH: Duration = Duration::from_secs(5);
/// How long an invite is kept, and how many.
const INVITE_FOR: u64 = 60 * 60;
const INVITES_KEPT: usize = 10;
/// Bridge crashes allowed for one run of Steam.
const CRASHES_ALLOWED: u32 = 3;

// ---- What the bridge says ----------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message {
    Friends { friends: Vec<LiveFriend> },
    Invite { from: String, lobby: String, appid: u32 },
    Alive,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct LiveFriend {
    id: String,
    name: String,
    state: u8,
    /// Playing something: a Steam game's appid (0 for a non-Steam game).
    playing: bool,
    appid: u32,
    lobby: Option<String>,
    server: Option<String>,
}

// ---- Steam running? -----------------------------------------------------------------

/// The running Steam client and who's signed in to it: (process ID, account ID).
fn steam_session() -> Option<(u32, u32)> {
    const KEY: &str = r"Software\Valve\Steam\ActiveProcess";
    let pid = steam::reg_dword(KEY, "pid").filter(|&p| p != 0)?;
    let account = steam::reg_dword(KEY, "ActiveUser").filter(|&a| a != 0)?;
    process_running(pid).then_some((pid, account))
}

fn process_running(pid: u32) -> bool {
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        let ok = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        ok && code == STILL_ACTIVE
    }
}

// ---- The bridge (its own process) ------------------------------------------------------

/// Layouts from the Steamworks SDK (8-byte packing on Windows).
#[repr(C)]
struct CallbackMsg {
    user: i32,
    callback: i32,
    param: *const u8,
    size: i32,
}

#[repr(C)]
#[derive(Default)]
struct FriendGameInfo {
    game_id: u64,
    ip: u32,
    port: u16,
    query_port: u16,
    lobby: u64,
}

/// LobbyInvite_t: a friend invited the user to a lobby (three u64s: who,
/// which lobby, which game).
const LOBBY_INVITE: i32 = 503;
/// k_EFriendFlagImmediate: actual friends.
const FRIEND_FLAG_IMMEDIATE: i32 = 0x04;

type CreateInterface = unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void;
type GetCallback = unsafe extern "C" fn(i32, *mut CallbackMsg) -> u8;
type FreeLastCallback = unsafe extern "C" fn(i32);

// ISteamClient (SteamClient017/018): methods 0, 1, 2 and 8.
type CreateSteamPipe = unsafe extern "system" fn(*mut c_void) -> i32;
type ConnectToGlobalUser = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type GetISteamFriends = unsafe extern "system" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;
// ISteamFriends (SteamFriends015/017): methods 3, 4, 6, 7 and 8. A CSteamID
// goes in as a u64; coming back (GetFriendByIndex) it's written through a
// pointer the caller passes after `this`, as MSVC does for member functions
// returning a class.
type GetFriendCount = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type GetFriendByIndex = unsafe extern "system" fn(*mut c_void, *mut u64, i32, i32) -> *mut u64;
type GetFriendPersonaState = unsafe extern "system" fn(*mut c_void, u64) -> i32;
type GetFriendPersonaName = unsafe extern "system" fn(*mut c_void, u64) -> *const c_char;
type GetFriendGamePlayed = unsafe extern "system" fn(*mut c_void, u64, *mut FriendGameInfo) -> u8;

/// Method `index` of a C++ object's table of functions.
unsafe fn method<F: Copy>(object: *mut c_void, index: usize) -> F {
    let table = *(object as *const *const *const c_void);
    std::mem::transmute_copy(&*table.add(index))
}

/// Write a line for The Pane; if it's gone, so is the bridge.
fn say(message: &Message) {
    let Ok(line) = serde_json::to_string(message) else { return };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
        std::process::exit(EXIT_STEAM_GONE);
    }
}

/// Run as the bridge (`--steam-bridge`); never returns.
pub fn bridge() -> ! {
    std::process::exit(unsafe { run_bridge() })
}

unsafe fn run_bridge() -> i32 {
    let Some(session) = steam_session() else { return EXIT_STEAM_GONE };
    let Some(dir) = steam::steam_dir() else { return EXIT_STEAM_GONE };

    // Steam's library and those it needs, from Steam's folder.
    SetDllDirectoryW(steam::wide(&dir.join("bin").to_string_lossy()).as_ptr());
    let library = LoadLibraryExW(
        steam::wide(&dir.join("steamclient64.dll").to_string_lossy()).as_ptr(),
        std::ptr::null_mut(),
        LOAD_WITH_ALTERED_SEARCH_PATH,
    );
    if library.is_null() {
        return EXIT_UNAVAILABLE;
    }
    let export = |name: &CStr| GetProcAddress(library, name.as_ptr().cast());
    let (Some(create), Some(get_callback), Some(free_callback)) =
        (export(c"CreateInterface"), export(c"Steam_BGetCallback"), export(c"Steam_FreeLastCallback"))
    else {
        return EXIT_UNAVAILABLE;
    };
    let create: CreateInterface = std::mem::transmute(create);
    let get_callback: GetCallback = std::mem::transmute(get_callback);
    let free_callback: FreeLastCallback = std::mem::transmute(free_callback);

    let first = |names: &[&CStr], get: &dyn Fn(&CStr) -> *mut c_void| {
        names.iter().map(|n| get(n)).find(|p| !p.is_null())
    };
    let Some(client) = first(&[c"SteamClient018", c"SteamClient017"], &|n| create(n.as_ptr(), std::ptr::null_mut()))
    else {
        return EXIT_UNAVAILABLE;
    };
    let pipe = method::<CreateSteamPipe>(client, 0)(client);
    if pipe == 0 {
        return EXIT_UNAVAILABLE;
    }
    let user = method::<ConnectToGlobalUser>(client, 2)(client, pipe);
    if user == 0 {
        return EXIT_UNAVAILABLE;
    }
    let get_friends = method::<GetISteamFriends>(client, 8);
    let Some(friends) = first(&[c"SteamFriends017", c"SteamFriends015"], &|n| get_friends(client, user, pipe, n.as_ptr()))
    else {
        return EXIT_UNAVAILABLE;
    };

    let mut last: Option<Vec<LiveFriend>> = None;
    let mut said = Instant::now();
    loop {
        // Steam quit or someone else signed in: its pipe is gone, so stop
        // before touching it again.
        if steam_session() != Some(session) {
            return EXIT_STEAM_GONE;
        }

        let mut msg = CallbackMsg { user: 0, callback: 0, param: std::ptr::null(), size: 0 };
        while get_callback(pipe, &mut msg) != 0 {
            if msg.callback == LOBBY_INVITE && msg.size >= 24 && !msg.param.is_null() {
                let field = |i: usize| (msg.param.add(i * 8) as *const u64).read_unaligned();
                let (from, lobby, game) = (field(0), field(1), field(2));
                say(&Message::Invite { from: from.to_string(), lobby: lobby.to_string(), appid: (game & 0xFF_FFFF) as u32 });
            }
            free_callback(pipe);
        }

        let list = read_friends(friends);
        if last.as_ref() != Some(&list) {
            say(&Message::Friends { friends: list.clone() });
            last = Some(list);
            said = Instant::now();
        } else if said.elapsed() >= HEARTBEAT {
            say(&Message::Alive);
            said = Instant::now();
        }
        std::thread::sleep(POLL);
    }
}

unsafe fn read_friends(friends: *mut c_void) -> Vec<LiveFriend> {
    let count = method::<GetFriendCount>(friends, 3)(friends, FRIEND_FLAG_IMMEDIATE);
    let by_index = method::<GetFriendByIndex>(friends, 4);
    let state_of = method::<GetFriendPersonaState>(friends, 6);
    let name_of = method::<GetFriendPersonaName>(friends, 7);
    let game_of = method::<GetFriendGamePlayed>(friends, 8);
    (0..count.clamp(0, 2000))
        .filter_map(|i| {
            let mut id = 0u64;
            by_index(friends, &mut id, i, FRIEND_FLAG_IMMEDIATE);
            // Only people: a Steam ID's account type (bits 52-55) is 1 for an
            // individual (groups and game servers are other types).
            if id == 0 || (id >> 52) & 0xF != 1 {
                return None;
            }
            let name = name_of(friends, id);
            let name = if name.is_null() { String::new() } else { CStr::from_ptr(name).to_string_lossy().into_owned() };
            let mut game = FriendGameInfo::default();
            let playing = game_of(friends, id, &mut game) != 0 && game.game_id != 0;
            // A CGameID: the appid in the low 24 bits, the kind in the next 8
            // (0 for a Steam game; mods and shortcuts to other games otherwise).
            let steam_game = playing && (game.game_id >> 24) & 0xFF == 0;
            Some(LiveFriend {
                id: id.to_string(),
                name,
                state: state_of(friends, id).clamp(0, 6) as u8,
                playing,
                appid: if steam_game { (game.game_id & 0xFF_FFFF) as u32 } else { 0 },
                lobby: (playing && game.lobby != 0).then(|| game.lobby.to_string()),
                server: (playing && game.ip != 0 && game.port != 0)
                    .then(|| format!("{}:{}", std::net::Ipv4Addr::from(game.ip), game.port)),
            })
        })
        .collect()
}

// ---- The Pane's side -----------------------------------------------------------------

#[derive(Clone)]
struct Invite {
    from: u64,
    lobby: String,
    appid: u32,
    at: u64,
}

/// An invite, for the Friends widget.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteView {
    from: String,
    name: String,
    has_avatar: bool,
    appid: u32,
    game: Option<String>,
    lobby: String,
    /// When it came (Unix time).
    at: u64,
}

struct Live {
    /// Friends as the bridge last saw them (None: no bridge running).
    friends: Option<Vec<steam::Friend>>,
    invites: Vec<Invite>,
}

static LIVE: Mutex<Live> = Mutex::new(Live { friends: None, invites: Vec::new() });
static STARTED: Once = Once::new();

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn changed(app: &AppHandle) {
    let _ = app.emit("steam-live", ());
}

/// Start following Steam (once; the Friends widget asks).
pub fn start(app: &AppHandle) {
    STARTED.call_once(|| {
        let app = app.clone();
        std::thread::spawn(move || supervise(app));
    });
}

/// Live friends (None while Steam can't be asked), and the invites still kept.
pub fn current() -> (Option<Vec<steam::Friend>>, Vec<InviteView>) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let cutoff = now().saturating_sub(INVITE_FOR);
    live.invites.retain(|i| i.at >= cutoff);
    let name_of = |id: u64| {
        live.friends.iter().flatten().find(|f| f.id == id.to_string()).map(|f| f.name.clone()).unwrap_or_default()
    };
    let wanted = live.invites.iter().map(|i| i.appid).collect();
    let games = steam::app_names(&wanted);
    let invites = live
        .invites
        .iter()
        .rev()
        .map(|i| InviteView {
            from: i.from.to_string(),
            name: name_of(i.from),
            has_avatar: steam::has_avatar(i.from),
            appid: i.appid,
            game: games.get(&i.appid).cloned(),
            lobby: i.lobby.clone(),
            at: i.at,
        })
        .collect();
    (live.friends.clone(), invites)
}

pub fn dismiss(app: &AppHandle, lobby: &str) {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).invites.retain(|i| i.lobby != lobby);
    changed(app);
}

/// A job object that ends its processes when The Pane ends (it's never closed
/// before that). Null if it couldn't be made.
fn job() -> HANDLE {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return job;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        job
    }
}

enum Ended {
    /// Steam went away; start another when it's back.
    SteamGone,
    /// Steam's library can't be used with this Steam: don't try again until it restarts.
    Unavailable,
    Crashed,
}

fn supervise(app: AppHandle) {
    let job = job();
    // The run of Steam that crashed the bridge too often, or can't be used.
    let mut given_up: Option<(u32, u32)> = None;
    let mut crashes: (Option<(u32, u32)>, u32) = (None, 0);
    loop {
        if let Some(session) = steam_session().filter(|s| given_up != Some(*s)) {
            let ended = run_bridge_process(&app, job);
            LIVE.lock().unwrap_or_else(|e| e.into_inner()).friends = None;
            changed(&app);
            match ended {
                Some(Ended::SteamGone) => {}
                Some(Ended::Unavailable) | None => given_up = Some(session),
                Some(Ended::Crashed) => {
                    if crashes.0 != Some(session) {
                        crashes = (Some(session), 0);
                    }
                    crashes.1 += 1;
                    crate::debug_log::log(format!("steam: bridge crashed ({} for this Steam session)", crashes.1));
                    if crashes.1 >= CRASHES_ALLOWED {
                        given_up = Some(session);
                    }
                }
            }
        }
        std::thread::sleep(WATCH);
    }
}

/// Run a bridge until it ends, passing on what it says. None if it couldn't start.
fn run_bridge_process(app: &AppHandle, job: HANDLE) -> Option<Ended> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(std::env::current_exe().ok()?)
        .arg(BRIDGE_FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    if !job.is_null() {
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) };
    }
    let out = child.stdout.take()?;
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        match serde_json::from_str::<Message>(&line) {
            Ok(Message::Friends { friends }) => {
                let wanted = friends.iter().map(|f| f.appid).filter(|&a| a != 0).collect();
                let games = steam::app_names(&wanted);
                let friends = friends
                    .into_iter()
                    .map(|f| {
                        let id64: u64 = f.id.parse().unwrap_or(0);
                        steam::Friend {
                            has_avatar: steam::has_avatar(id64),
                            state: Some(f.state),
                            playing: f.playing,
                            appid: (f.appid != 0).then_some(f.appid),
                            game: games.get(&f.appid).cloned(),
                            lobby: f.lobby,
                            server: f.server,
                            id: f.id,
                            name: f.name,
                        }
                    })
                    .collect();
                LIVE.lock().unwrap_or_else(|e| e.into_inner()).friends = Some(friends);
                changed(app);
            }
            Ok(Message::Invite { from, lobby, appid }) => {
                let Ok(from) = from.parse::<u64>() else { continue };
                if from < STEAM_ID_BASE || lobby == "0" {
                    continue;
                }
                let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
                live.invites.retain(|i| i.lobby != lobby);
                live.invites.push(Invite { from, lobby, appid, at: now() });
                let excess = live.invites.len().saturating_sub(INVITES_KEPT);
                live.invites.drain(..excess);
                drop(live);
                changed(app);
            }
            Ok(Message::Alive) | Err(_) => {}
        }
    }
    let code = child.wait().ok()?.code();
    Some(match code {
        Some(EXIT_STEAM_GONE) => Ended::SteamGone,
        Some(EXIT_UNAVAILABLE) => Ended::Unavailable,
        _ => Ended::Crashed,
    })
}
