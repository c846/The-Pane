//! Steam, for the Steam widgets: the games installed, the ones played lately,
//! friends, and recent achievements.
//!
//! Everything comes from the files the Steam client keeps on this PC. The
//! Pane never goes online for any of it: Steam does that, and keeps these
//! files up to date.
//! - steamapps/libraryfolders.vdf lists the library folders, each holding an
//!   appmanifest_<appid>.acf for every game installed there;
//! - config/loginusers.vdf says who signed in last;
//! - userdata/<account id>/config/localconfig.vdf says when each game was
//!   last played and for how long in all, and holds the friends Steam knows
//!   about (their names);
//! - config/avatarcache/<steam id>.png are their avatars;
//! - appcache/stats holds each game's achievements
//!   (UserGameStatsSchema_<appid>.bin) and which the user has unlocked, and
//!   when (UserGameStats_<account id>_<appid>.bin), in Steam's binary
//!   KeyValues; Steam writes them for games played on this PC;
//! - appcache/librarycache holds the games' artwork.
//!
//! Steam doesn't write down whether friends are online, what they're
//! playing, or invites; those are asked of the running Steam client, in a
//! separate process (steam_live.rs).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tauri::ipc::Response;
use tauri::AppHandle;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};

/// A 64-bit Steam ID is this plus the account ID (the number in userdata\).
pub(crate) const STEAM_ID_BASE: u64 = 76561197960265728;

/// How long what was read is reused before the files are read again.
const LIBRARY_FOR: Duration = Duration::from_secs(10);
const ACHIEVEMENTS_FOR: Duration = Duration::from_secs(30);

/// Achievements are read for this many games: those whose stats Steam
/// changed last (unlocking one changes them).
const ACHIEVEMENT_GAMES: usize = 30;
/// …and at most this many of the newest are kept.
const ACHIEVEMENTS_KEPT: usize = 40;

// ---- Steam's files: KeyValues ("VDF") ------------------------------------------
//
// The text form: nested "key" "value" pairs and "key" { ... } blocks, with
// // comments. The binary form (appcache\stats): a type byte, a key, and a
// value, with numbers kept here as text so both read the same way.

enum Vdf {
    Str(String),
    Map(Vec<(String, Vdf)>),
}

impl Vdf {
    /// A key's value (keys aren't case-sensitive: Steam writes both "apps" and "Apps").
    fn get(&self, key: &str) -> Option<&Vdf> {
        self.entries().iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }

    fn at(&self, path: &[&str]) -> Option<&Vdf> {
        path.iter().try_fold(self, |v, k| v.get(k))
    }

    fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Str(s) => Some(s),
            Vdf::Map(_) => None,
        }
    }

    fn num<T: std::str::FromStr>(&self, key: &str) -> Option<T> {
        self.str(key)?.trim().parse().ok()
    }

    fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Map(m) => m,
            Vdf::Str(_) => &[],
        }
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

fn tokens(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => {}
                        },
                        _ => s.push(c),
                    }
                }
                out.push(Token::Text(s));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            _ => {
                let mut s = String::from(c);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || matches!(next, '{' | '}' | '"') {
                        break;
                    }
                    s.push(next);
                    chars.next();
                }
                // Conditions such as [$WIN32] are neither keys nor values.
                if !(s.starts_with('[') && s.ends_with(']')) {
                    out.push(Token::Text(s));
                }
            }
        }
    }
    out
}

fn parse_map(tokens: &mut impl Iterator<Item = Token>) -> Vec<(String, Vdf)> {
    let mut map = Vec::new();
    while let Some(token) = tokens.next() {
        match token {
            Token::Close => break,
            // A block without a key: skipped.
            Token::Open => {
                parse_map(tokens);
            }
            Token::Text(key) => match tokens.next() {
                Some(Token::Text(value)) => map.push((key, Vdf::Str(value))),
                Some(Token::Open) => {
                    let inner = parse_map(tokens);
                    map.push((key, Vdf::Map(inner)));
                }
                _ => break,
            },
        }
    }
    map
}

fn read_vdf(path: &Path) -> Option<Vdf> {
    let bytes = std::fs::read(path).ok()?;
    let mut tokens = tokens(&String::from_utf8_lossy(&bytes)).into_iter();
    Some(Vdf::Map(parse_map(&mut tokens)))
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    /// Newer appinfo.vdf files write each key once, in a table at the end,
    /// and then only its number.
    keys: Option<&'a [String]>,
}

impl Reader<'_> {
    fn key(&mut self) -> Option<String> {
        match self.keys {
            Some(keys) => keys.get(u32::from_le_bytes(self.take()?) as usize).cloned(),
            None => self.text(),
        }
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let bytes = self.data.get(self.pos..self.pos + N)?.try_into().ok()?;
        self.pos += N;
        Some(bytes)
    }

    /// A string ending in a 0 byte.
    fn text(&mut self) -> Option<String> {
        let len = self.data.get(self.pos..)?.iter().position(|&b| b == 0)?;
        let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + len]).into_owned();
        self.pos += len + 1;
        Some(s)
    }

    /// A UTF-16 string ending in a 0.
    fn wide_text(&mut self) -> Option<String> {
        let mut units = Vec::new();
        loop {
            match u16::from_le_bytes(self.take()?) {
                0 => return Some(String::from_utf16_lossy(&units)),
                u => units.push(u),
            }
        }
    }
}

fn parse_binary_map(r: &mut Reader) -> Option<Vec<(String, Vdf)>> {
    let mut map = Vec::new();
    loop {
        // The outermost block may end with the file instead of an end byte.
        let Some([kind]) = r.take::<1>() else { return Some(map) };
        if kind == 8 || kind == 11 {
            return Some(map);
        }
        let key = r.key()?;
        let value = match kind {
            0 => Vdf::Map(parse_binary_map(r)?),
            1 => Vdf::Str(r.text()?),
            2 => Vdf::Str(i32::from_le_bytes(r.take()?).to_string()),
            3 => Vdf::Str(f32::from_le_bytes(r.take()?).to_string()),
            4 | 6 => Vdf::Str(u32::from_le_bytes(r.take()?).to_string()),
            5 => Vdf::Str(r.wide_text()?),
            7 => Vdf::Str(u64::from_le_bytes(r.take()?).to_string()),
            10 => Vdf::Str(i64::from_le_bytes(r.take()?).to_string()),
            _ => return None,
        };
        map.push((key, value));
    }
}

fn read_binary_vdf(path: &Path) -> Option<Vdf> {
    let data = std::fs::read(path).ok()?;
    parse_binary_map(&mut Reader { data: &data, pos: 0, keys: None }).map(Vdf::Map)
}

/// The names of these apps, from Steam's app info cache
/// (appcache\appinfo.vdf). Steam fills it in for every app it shows, games
/// friends are playing included. Apps it doesn't have are left out.
pub(crate) fn app_names(wanted: &HashSet<u32>) -> HashMap<u32, String> {
    // What was looked up (None: not there), until Steam rewrites the file.
    static CACHE: Mutex<Option<(Option<SystemTime>, HashMap<u32, Option<String>>)>> = Mutex::new(None);
    let Some(path) = steam_dir().map(|s| s.join("appcache").join("appinfo.vdf")) else { return HashMap::new() };
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().map(|(m, _)| *m) != Some(modified) {
        *guard = Some((modified, HashMap::new()));
    }
    let known = &mut guard.as_mut().unwrap().1;
    let missing: HashSet<u32> = wanted.iter().copied().filter(|id| !known.contains_key(id)).collect();
    if !missing.is_empty() {
        let found = read_app_names(&std::fs::read(&path).unwrap_or_default(), &missing);
        for id in missing {
            known.insert(id, found.get(&id).cloned());
        }
    }
    wanted.iter().filter_map(|id| Some((*id, known.get(id)?.clone()?))).collect()
}

/// Reads appinfo.vdf (versions 27 to 29): a header, then one entry per app
/// (its appid, its size, a fixed header, and its info in binary KeyValues),
/// ending with appid 0; version 29 adds the table of keys.
fn read_app_names(data: &[u8], wanted: &HashSet<u32>) -> HashMap<u32, String> {
    let u32_at = |p: usize| Some(u32::from_le_bytes(data.get(p..p + 4)?.try_into().ok()?));
    let mut names = HashMap::new();
    let Some(magic) = u32_at(0) else { return names };
    let version = magic & 0xFF;
    if magic >> 8 != 0x07_5644 || !(0x27..=0x29).contains(&version) {
        return names;
    }
    let mut pos = 8;
    let keys: Option<Vec<String>> = if version >= 0x29 {
        let Some(offset) = data.get(8..16).and_then(|b| b.try_into().ok()).map(i64::from_le_bytes) else { return names };
        pos = 16;
        let mut r = Reader { data, pos: offset as usize, keys: None };
        let Some(count) = r.take::<4>().map(u32::from_le_bytes) else { return names };
        Some((0..count).map_while(|_| r.text()).collect())
    } else {
        None
    };
    // State, last updated, access token, SHA-1 (text), change number, and in
    // 28 and up the binary data's SHA-1.
    let header = 4 + 4 + 8 + 20 + 4 + if version >= 0x28 { 20 } else { 0 };
    while let (Some(appid), Some(size)) = (u32_at(pos), u32_at(pos + 4)) {
        let start = pos + 8;
        let end = start + size as usize;
        if appid == 0 || end > data.len() {
            break;
        }
        if wanted.contains(&appid) {
            let mut r = Reader { data: &data[..end], pos: start + header, keys: keys.as_deref() };
            let info = parse_binary_map(&mut r).map(Vdf::Map);
            let name = info.as_ref().and_then(|v| v.at(&["appinfo", "common"]).or_else(|| v.get("common"))).and_then(|c| c.str("name"));
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                names.insert(appid, name.to_string());
            }
            if names.len() == wanted.len() {
                break;
            }
        }
        pos = end;
    }
    names
}

// ---- Where things are ------------------------------------------------------------

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_string(subkey: &str, name: &str) -> Option<String> {
    let (subkey, name) = (wide(subkey), wide(name));
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if err != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub(crate) fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    let (subkey, name) = (wide(subkey), wide(name));
    let mut value = 0u32;
    let mut size = 4u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    (err == 0).then_some(value)
}

/// Where Steam is installed, if it is.
pub(crate) fn steam_dir() -> Option<PathBuf> {
    let registered = reg_string(r"Software\Valve\Steam", "SteamPath").map(PathBuf::from);
    let usual = std::env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Steam"));
    [registered, usual].into_iter().flatten().find(|p| p.join("steamapps").is_dir())
}

/// The language Steam is set to (e.g. "english"), for achievement names.
fn steam_language() -> String {
    reg_string(r"Software\Valve\Steam", "Language").filter(|l| !l.is_empty()).unwrap_or_else(|| "english".into())
}

fn stats_dir(steam: &Path) -> PathBuf {
    steam.join("appcache").join("stats")
}

fn schema_file(steam: &Path, appid: u32) -> PathBuf {
    stats_dir(steam).join(format!("UserGameStatsSchema_{appid}.bin"))
}

/// A game's part of its schema file (under its appid).
fn schema_root(schema: &Vdf, appid: u32) -> Option<&Vdf> {
    schema.get(&appid.to_string()).or_else(|| schema.entries().first().map(|(_, v)| v))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

// ---- Games -----------------------------------------------------------------------

/// Every Steam library folder: Steam's own, and any others the user added.
fn library_dirs(steam: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![steam.to_path_buf()];
    let Some(vdf) = read_vdf(&steam.join("steamapps").join("libraryfolders.vdf")) else { return dirs };
    let Some(folders) = vdf.get("libraryfolders") else { return dirs };
    for (key, entry) in folders.entries() {
        // Folders are numbered; older files also hold a few other settings.
        if !key.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // Newer files: "0" { "path" "…" }; older ones: "1" "…".
        let path = match entry {
            Vdf::Str(s) => Some(s.as_str()),
            map => map.str("path"),
        };
        if let Some(path) = path.map(PathBuf::from) {
            if !dirs.iter().any(|d| same_dir(d, &path)) {
                dirs.push(path);
            }
        }
    }
    dirs
}

/// Things Steam installs that aren't games.
fn is_tool(appid: u32, name: &str) -> bool {
    appid == 228980 // Steamworks Common Redistributables
        || name.starts_with("Proton")
        || name.starts_with("Steam Linux Runtime")
        || name.starts_with("Steamworks Common")
}

struct Installed {
    appid: u32,
    name: String,
    last_played: u64,
}

fn installed_games(libraries: &[PathBuf]) -> Vec<Installed> {
    let mut games: Vec<Installed> = Vec::new();
    for lib in libraries {
        let Ok(dir) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        for entry in dir.flatten() {
            let file = entry.file_name().to_string_lossy().to_lowercase();
            if !(file.starts_with("appmanifest_") && file.ends_with(".acf")) {
                continue;
            }
            let Some(vdf) = read_vdf(&entry.path()) else { continue };
            let Some(state) = vdf.get("AppState") else { continue };
            let (Some(appid), Some(name)) = (state.num::<u32>("appid"), state.str("name")) else { continue };
            // Bit 4: fully installed (it stays set while an update downloads).
            let flags: u32 = state.num("StateFlags").unwrap_or(0);
            if flags & 4 == 0 || is_tool(appid, name) || games.iter().any(|g| g.appid == appid) {
                continue;
            }
            games.push(Installed { appid, name: name.to_string(), last_played: state.num("LastPlayed").unwrap_or(0) });
        }
    }
    games
}

/// The account signed in to Steam now, or else the one signed in last:
/// (64-bit Steam ID, name).
fn current_user(steam: &Path) -> Option<(u64, String)> {
    let active = reg_dword(r"Software\Valve\Steam\ActiveProcess", "ActiveUser")
        .filter(|&a| a != 0)
        .map(|a| a as u64 + STEAM_ID_BASE);
    let vdf = read_vdf(&steam.join("config").join("loginusers.vdf"));
    let users = vdf.as_ref().and_then(|v| v.get("users"));
    let best = users.into_iter().flat_map(|u| u.entries()).filter_map(|(id, user)| {
        let id: u64 = id.parse().ok()?;
        let rank = if Some(id) == active {
            u64::MAX
        } else if user.str("MostRecent") == Some("1") {
            u64::MAX - 1
        } else {
            user.num("Timestamp").unwrap_or(0)
        };
        Some((rank, id, user.str("PersonaName").unwrap_or_default().to_string()))
    });
    match best.max_by_key(|(rank, _, _)| *rank) {
        Some((_, id, name)) => Some((id, name)),
        None => active.map(|id| (id, String::new())),
    }
}

fn local_config(steam: &Path, id64: u64) -> Option<Vdf> {
    let account = id64.saturating_sub(STEAM_ID_BASE);
    read_vdf(&steam.join("userdata").join(account.to_string()).join("config").join("localconfig.vdf"))
}

/// When each game was last played (Unix time) and for how long in all (minutes).
fn played(config: &Vdf) -> HashMap<u32, (u64, u32)> {
    let Some(apps) = config.at(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]) else {
        return HashMap::new();
    };
    apps.entries()
        .iter()
        .filter_map(|(id, app)| {
            let appid: u32 = id.parse().ok()?;
            let last: u64 = app.num("LastPlayed").unwrap_or(0);
            (last > 0).then(|| (appid, (last, app.num("Playtime").unwrap_or(0))))
        })
        .collect()
}

// ---- Friends ---------------------------------------------------------------------

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Friend {
    /// The 64-bit Steam ID, as text (it's too big for a JavaScript number).
    pub(crate) id: String,
    pub(crate) name: String,
    /// Whether Steam has their avatar saved (see `steam_avatar`).
    pub(crate) has_avatar: bool,
    // The rest only while the running Steam client can be asked (steam_live.rs).
    /// 0 offline, 1 online, 2 busy, 3 away, 4 snooze, 5 looking to trade,
    /// 6 looking to play.
    pub(crate) state: Option<u8>,
    /// Playing something: its appid (None for a non-Steam game), and name if known.
    pub(crate) playing: bool,
    pub(crate) appid: Option<u32>,
    pub(crate) game: Option<String>,
    /// A lobby or game server of theirs that can be joined.
    pub(crate) lobby: Option<String>,
    pub(crate) server: Option<String>,
}

pub(crate) fn has_avatar(id64: u64) -> bool {
    steam_dir().is_some_and(|s| s.join("config").join("avatarcache").join(format!("{id64}.png")).is_file())
}

/// The friends Steam keeps in the account's settings, by name. `games` are
/// the names of games Steam knows (lowercase): Steam keeps the names of
/// groups here too, and a game's own group is named after it.
fn friends(steam: &Path, config: &Vdf, me: u64, games: &HashSet<String>) -> Vec<Friend> {
    let Some(list) = config.at(&["UserLocalConfigStore", "friends"]) else { return Vec::new() };
    let avatars = steam.join("config").join("avatarcache");
    let mut friends: Vec<Friend> = list
        .entries()
        .iter()
        .filter_map(|(key, entry)| {
            // Friends are listed by account ID (32 bits), among a few
            // settings and groups (listed by their whole, 64-bit, ID).
            let account: u64 = key.parse().ok()?;
            if account == 0 || account > u32::MAX as u64 {
                return None;
            }
            let name = entry.str("name").filter(|n| !n.is_empty() && !games.contains(&n.to_lowercase()))?;
            let id = account + STEAM_ID_BASE;
            (id != me).then(|| Friend {
                id: id.to_string(),
                name: name.to_string(),
                has_avatar: avatars.join(format!("{id}.png")).is_file(),
                ..Friend::default()
            })
        })
        .collect();
    friends.sort_by_cached_key(|f| f.name.to_lowercase());
    friends
}

// ---- Hidden games ----------------------------------------------------------------

/// The games the user hid in Steam's library, which the widgets leave out.
/// Steam keeps its collections ("hidden" among them) in the account's cloud
/// storage file; older versions kept them in localconfig.vdf, and older still
/// marked each hidden game in sharedconfig.vdf. The newest of these there is wins.
fn hidden_games(steam: &Path, config: Option<&Vdf>, id64: u64) -> HashSet<u32> {
    let account = id64.saturating_sub(STEAM_ID_BASE).to_string();
    let user = steam.join("userdata").join(account);

    // The "added" appids of a collection, less its "removed" ones.
    fn collection(c: &serde_json::Value) -> HashSet<u32> {
        let ids = |key: &str| -> HashSet<u32> {
            c.get(key)
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_u64()).map(|v| v as u32).collect())
                .unwrap_or_default()
        };
        let removed = ids("removed");
        ids("added").into_iter().filter(|id| !removed.contains(id)).collect()
    }

    // Cloud storage: [["user-collections.hidden", {"value": "<collection as JSON>", …}], …]
    let cloud = std::fs::read_to_string(user.join("config").join("cloudstorage").join("cloud-storage-namespace-1.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(entries) = cloud.as_ref().and_then(|v| v.as_array()) {
        let hidden = entries.iter().find_map(|e| {
            let pair = e.as_array()?;
            (pair.first()?.as_str()? == "user-collections.hidden").then(|| pair.get(1)).flatten()
        });
        if let Some(entry) = hidden {
            if entry.get("is_deleted").and_then(|v| v.as_bool()) == Some(true) {
                return HashSet::new();
            }
            if let Some(value) = entry.get("value").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str(s).ok()) {
                return collection(&value);
            }
        }
    }

    // localconfig.vdf: "WebStorage" { "user-collections" "{\"hidden\": {…}, …}" }
    let web = config
        .and_then(|c| c.at(&["UserLocalConfigStore", "WebStorage"]))
        .and_then(|w| w.str("user-collections"))
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
    if let Some(hidden) = web.as_ref().and_then(|w| w.get("hidden")) {
        return collection(hidden);
    }

    // sharedconfig.vdf: … "apps" { "<appid>" { "Hidden" "1" } }
    let shared = read_vdf(&user.join("7").join("remote").join("sharedconfig.vdf"));
    let apps = shared.as_ref().and_then(|s| s.at(&["UserRoamingConfigStore", "Software", "Valve", "Steam", "apps"]));
    apps.map(|apps| {
        apps.entries()
            .iter()
            .filter(|(_, app)| app.str("Hidden") == Some("1"))
            .filter_map(|(id, _)| id.parse().ok())
            .collect()
    })
    .unwrap_or_default()
}

// ---- Achievements ----------------------------------------------------------------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Achievement {
    appid: u32,
    game: String,
    name: String,
    description: String,
    /// When it was unlocked (Unix time).
    unlocked: u64,
    /// How many of the game's achievements are unlocked, of how many.
    game_unlocked: u32,
    game_total: u32,
}

/// A name or description in the schema: text, or one per language.
fn localized(value: Option<&Vdf>, language: &str) -> String {
    match value {
        Some(Vdf::Str(s)) => s.clone(),
        Some(map) => map
            .str(language)
            .or_else(|| map.str("english"))
            .or_else(|| {
                map.entries().iter().find_map(|(k, v)| match v {
                    Vdf::Str(s) if !k.eq_ignore_ascii_case("token") => Some(s.as_str()),
                    _ => None,
                })
            })
            .unwrap_or_default()
            .to_string(),
        None => String::new(),
    }
}

/// The unlock times kept with a block of achievements: bit -> Unix time.
fn unlock_times(progress: &Vdf) -> Option<&Vdf> {
    progress
        .get("AchievementTimes")
        .or_else(|| progress.entries().iter().map(|(_, v)| v).find(|v| matches!(v, Vdf::Map(_))))
}

/// One game's unlocked achievements (those with a time), from its schema
/// and the user's progress.
fn game_achievements(
    steam: &Path,
    appid: u32,
    progress_file: &Path,
    names: &HashMap<u32, String>,
    language: &str,
) -> Vec<Achievement> {
    let (Some(schema), Some(progress)) = (read_binary_vdf(&schema_file(steam, appid)), read_binary_vdf(progress_file))
    else {
        return Vec::new();
    };
    let Some(root) = schema_root(&schema, appid) else { return Vec::new() };
    let game = names.get(&appid).cloned().or_else(|| root.str("gamename").map(String::from)).unwrap_or_default();
    if game.is_empty() {
        return Vec::new();
    }
    let progress = progress.get("cache").unwrap_or(&progress);

    // Achievements are bits: up to 32 in each block ("stat") of the schema,
    // set in that block's "data" in the user's progress once unlocked.
    let mut total = 0;
    let mut unlocked = Vec::new();
    for (stat_id, stat) in root.get("stats").map(Vdf::entries).unwrap_or_default() {
        let Some(bits) = stat.get("bits") else { continue };
        let mine = progress.get(stat_id);
        let data = mine.and_then(|m| m.num::<i64>("data")).unwrap_or(0) as u64 & 0xFFFF_FFFF;
        let times = mine.and_then(unlock_times);
        for (bit, achievement) in bits.entries() {
            let Ok(n) = bit.parse::<u32>() else { continue };
            if n >= 32 {
                continue;
            }
            total += 1;
            if data >> n & 1 == 0 {
                continue;
            }
            let name = localized(achievement.at(&["display", "name"]), language);
            let name = if name.is_empty() { achievement.str("name").unwrap_or_default().to_string() } else { name };
            let time: u64 = times.and_then(|t| t.num(bit)).unwrap_or(0);
            unlocked.push((time, name, localized(achievement.at(&["display", "desc"]), language)));
        }
    }
    let count = unlocked.len() as u32;
    unlocked
        .into_iter()
        // Without a time it can't be placed among the recent ones.
        .filter(|(time, _, _)| *time > 0)
        .map(|(time, name, description)| Achievement {
            appid,
            game: game.clone(),
            name,
            description,
            unlocked: time,
            game_unlocked: count,
            game_total: total,
        })
        .collect()
}

/// The newest achievements unlocked, in the games whose stats Steam saved last.
/// Not those of `hidden` games.
fn recent_achievements(
    steam: &Path,
    account: u64,
    names: &HashMap<u32, String>,
    hidden: &HashSet<u32>,
) -> Vec<Achievement> {
    let prefix = format!("usergamestats_{account}_");
    let mut files: Vec<(SystemTime, u32, PathBuf)> = std::fs::read_dir(stats_dir(steam))
        .map(|dir| {
            dir.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    let appid: u32 = name.strip_prefix(&prefix)?.strip_suffix(".bin")?.parse().ok()?;
                    if hidden.contains(&appid) {
                        return None;
                    }
                    let modified = e.metadata().ok()?.modified().ok()?;
                    Some((modified, appid, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|(modified, _, _)| Reverse(*modified));
    files.truncate(ACHIEVEMENT_GAMES);

    let language = steam_language();
    let mut all: Vec<Achievement> = files
        .iter()
        .flat_map(|(_, appid, path)| game_achievements(steam, *appid, path, names, &language))
        .collect();
    all.sort_by_key(|a| Reverse(a.unlocked));
    all.truncate(ACHIEVEMENTS_KEPT);
    all
}

// ---- Reading it all --------------------------------------------------------------

#[derive(Clone, Serialize)]
pub struct User {
    /// The 64-bit Steam ID, as text.
    id: String,
    name: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    appid: u32,
    name: String,
    installed: bool,
    /// Unix time; 0 if never played on this PC.
    last_played: u64,
    /// Minutes played in all, as far as this PC knows.
    playtime: u32,
}

#[derive(Clone, Serialize)]
pub struct Library {
    /// Whether Steam is installed.
    found: bool,
    user: Option<User>,
    /// Installed games, and played ones that have since been uninstalled
    /// (those whose names Steam still has), by name. Not those hidden in
    /// Steam's library.
    games: Vec<Game>,
    /// The games hidden in Steam's library (their achievements are left out too).
    #[serde(skip)]
    hidden: HashSet<u32>,
}

#[derive(Clone)]
struct Snapshot {
    library: Library,
    friends: Vec<Friend>,
}

fn nothing() -> Snapshot {
    Snapshot { library: Library { found: false, user: None, games: Vec::new(), hidden: HashSet::new() }, friends: Vec::new() }
}

fn read_all() -> Snapshot {
    let Some(steam) = steam_dir() else { return nothing() };
    let user = current_user(&steam);
    let config = user.as_ref().and_then(|(id, _)| local_config(&steam, *id));
    let played = config.as_ref().map(played).unwrap_or_default();
    let hidden = user.as_ref().map(|(id, _)| hidden_games(&steam, config.as_ref(), *id)).unwrap_or_default();

    let installed = installed_games(&library_dirs(&steam));
    let installed_ids: HashSet<u32> = installed.iter().map(|g| g.appid).collect();
    let mut games: Vec<Game> = installed
        .into_iter()
        .map(|g| {
            let (last, minutes) = played.get(&g.appid).copied().unwrap_or((g.last_played, 0));
            Game { appid: g.appid, name: g.name, installed: true, last_played: last, playtime: minutes }
        })
        .collect();
    // Played but uninstalled: named by its achievements' schema, when Steam kept one.
    for (&appid, &(last, minutes)) in &played {
        if installed_ids.contains(&appid) {
            continue;
        }
        let Some(schema) = read_binary_vdf(&schema_file(&steam, appid)) else { continue };
        let Some(name) = schema_root(&schema, appid).and_then(|r| r.str("gamename")).filter(|n| !n.is_empty()) else {
            continue;
        };
        if !is_tool(appid, name) {
            games.push(Game { appid, name: name.to_string(), installed: false, last_played: last, playtime: minutes });
        }
    }
    games.sort_by_cached_key(|g| g.name.to_lowercase());

    let game_names: HashSet<String> = games.iter().map(|g| g.name.to_lowercase()).collect();
    let friends = match (&config, &user) {
        (Some(config), Some((id, _))) => friends(&steam, config, *id, &game_names),
        _ => Vec::new(),
    };
    games.retain(|g| !hidden.contains(&g.appid));

    Snapshot {
        library: Library { found: true, user: user.map(|(id, name)| User { id: id.to_string(), name }), games, hidden },
        friends,
    }
}

type Slot<T> = Mutex<Option<(Instant, T)>>;

fn cached<T: Clone>(slot: &Slot<T>, max_age: Duration) -> Option<T> {
    let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().filter(|(at, _)| at.elapsed() < max_age).map(|(_, v)| v.clone())
}

fn keep<T>(slot: &Slot<T>, value: T) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), value));
}

static SNAPSHOT: Slot<Snapshot> = Mutex::new(None);
static ACHIEVEMENTS: Slot<Option<Vec<Achievement>>> = Mutex::new(None);

async fn snapshot() -> Snapshot {
    if let Some(s) = cached(&SNAPSHOT, LIBRARY_FOR) {
        return s;
    }
    let s = tauri::async_runtime::spawn_blocking(read_all).await.unwrap_or_else(|_| nothing());
    keep(&SNAPSHOT, s.clone());
    s
}

// ---- Commands --------------------------------------------------------------------

#[tauri::command]
pub async fn steam_library() -> Library {
    snapshot().await.library
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Friends {
    /// Whether the running Steam client is being asked, so who's online and
    /// playing is known (otherwise just names, from Steam's files).
    live: bool,
    /// Playing first, then online, then offline, each by name (just by name
    /// when not live).
    friends: Vec<Friend>,
    /// Invites to friends' games, newest first.
    invites: Vec<crate::steam_live::InviteView>,
}

/// The account's friends and invites; None if no one has signed in to Steam
/// here. Starts asking the running Steam client (steam_live.rs) the first time.
#[tauri::command]
pub async fn steam_friends(app: AppHandle) -> Option<Friends> {
    crate::steam_live::start(&app);
    let s = snapshot().await;
    s.library.user.as_ref()?;
    let (live, invites) = crate::steam_live::current();
    let Some(mut friends) = live else { return Some(Friends { live: false, friends: s.friends, invites }) };
    let rank = |f: &Friend| if f.playing { 0 } else if f.state.unwrap_or(0) != 0 { 1 } else { 2 };
    friends.sort_by_cached_key(|f| (rank(f), f.name.to_lowercase()));
    Some(Friends { live: true, friends, invites })
}

/// Forget an invite (by its lobby) once it's been joined or dismissed.
#[tauri::command]
pub fn steam_dismiss_invite(app: AppHandle, lobby: String) {
    crate::steam_live::dismiss(&app, &lobby);
}

/// The newest achievements unlocked; None if no one has signed in to Steam here.
#[tauri::command]
pub async fn steam_achievements() -> Option<Vec<Achievement>> {
    if let Some(list) = cached(&ACHIEVEMENTS, ACHIEVEMENTS_FOR) {
        return list;
    }
    let library = snapshot().await.library;
    let list = match library.user.as_ref().and_then(|u| u.id.parse::<u64>().ok()) {
        Some(id64) => {
            let names: HashMap<u32, String> = library.games.iter().map(|g| (g.appid, g.name.clone())).collect();
            let hidden = library.hidden;
            tauri::async_runtime::spawn_blocking(move || {
                steam_dir()
                    .map(|steam| recent_achievements(&steam, id64 - STEAM_ID_BASE, &names, &hidden))
                    .unwrap_or_default()
            })
            .await
            .ok()
        }
        None => None,
    };
    keep(&ACHIEVEMENTS, list.clone());
    list
}

/// A game's artwork from Steam's cache: "header" (460x215) or "portrait"
/// (600x900). Empty if Steam hasn't saved it.
#[tauri::command]
pub async fn steam_art(appid: u32, kind: String) -> Response {
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        find_art(appid, &kind).and_then(|p| std::fs::read(p).ok()).unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Response::new(bytes)
}

fn find_art(appid: u32, kind: &str) -> Option<PathBuf> {
    let files: &[&str] = match kind {
        "portrait" => &["library_600x900.jpg", "library_600x900_2x.jpg"],
        _ => &["header.jpg", "library_header.jpg"],
    };
    let cache = steam_dir()?.join("appcache").join("librarycache");
    let folder = cache.join(appid.to_string());
    // Inside the game's folder, newer Steams sometimes keep them one folder down.
    let subfolders: Vec<PathBuf> = std::fs::read_dir(&folder)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    for file in files {
        // Older Steams: librarycache\<appid>_header.jpg; newer: librarycache\<appid>\header.jpg.
        let candidates = [cache.join(format!("{appid}_{file}")), folder.join(file)]
            .into_iter()
            .chain(subfolders.iter().map(|d| d.join(file)));
        for path in candidates {
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// A friend's avatar from Steam's cache (empty if it isn't there).
#[tauri::command]
pub async fn steam_avatar(steamid: String) -> Response {
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        let id: u64 = steamid.parse().ok()?;
        std::fs::read(steam_dir()?.join("config").join("avatarcache").join(format!("{id}.png"))).ok()
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    Response::new(bytes)
}

/// Hand something to Steam (closing the pane): play a game, show it in the
/// library or the store, open a friend's chat or profile, join a friend's
/// lobby or server. Only these fixed steam:// links, built from numbers, are
/// ever opened.
#[tauri::command]
pub fn steam_open(
    app: AppHandle,
    action: String,
    appid: Option<u32>,
    steamid: Option<String>,
    lobby: Option<String>,
    server: Option<String>,
) -> Result<(), String> {
    let id64 = || steamid.as_deref().and_then(|s| s.parse::<u64>().ok()).ok_or("Not a Steam ID");
    let lobby = || lobby.as_deref().and_then(|s| s.parse::<u64>().ok()).filter(|&l| l != 0).ok_or("Not a lobby");
    let game = || appid.filter(|&a| a > 0).ok_or("Not a Steam game");
    // An IPv4 address and port, rebuilt from the numbers.
    let server = || -> Result<String, &str> {
        let (ip, port) = server.as_deref().and_then(|s| s.split_once(':')).ok_or("Not a server")?;
        let ip: std::net::Ipv4Addr = ip.parse().map_err(|_| "Not a server")?;
        let port: u16 = port.parse().map_err(|_| "Not a server")?;
        Ok(format!("{ip}:{port}"))
    };
    let target = match action.as_str() {
        "play" => format!("steam://rungameid/{}", game()?),
        "details" => format!("steam://nav/games/details/{}", game()?),
        "store" => format!("steam://store/{}", game()?),
        "library" => "steam://open/games".into(),
        "friends" => "steam://open/friends".into(),
        "chat" => format!("steam://friends/message/{}", id64()?),
        "profile" => format!("steam://url/SteamIDPage/{}", id64()?),
        "join" => format!("steam://joinlobby/{}/{}/{}", game()?, lobby()?, id64()?),
        "connect" => format!("steam://connect/{}", server()?),
        _ => return Err("Unknown Steam action".into()),
    };
    crate::apps::shell_open_from_pane(&app, &target);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A binary KeyValues file, written the way Steam writes them.
    enum B<'a> {
        Map(&'a str, Vec<B<'a>>),
        Str(&'a str, &'a str),
        Int(&'a str, i32),
    }

    fn write(items: &[B], out: &mut Vec<u8>) {
        for item in items {
            let (kind, key) = match item {
                B::Map(k, _) => (0u8, k),
                B::Str(k, _) => (1, k),
                B::Int(k, _) => (2, k),
            };
            out.push(kind);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            match item {
                B::Map(_, inner) => {
                    write(inner, out);
                    out.push(8);
                }
                B::Str(_, v) => {
                    out.extend_from_slice(v.as_bytes());
                    out.push(0);
                }
                B::Int(_, v) => out.extend_from_slice(&v.to_le_bytes()),
            }
        }
    }

    fn binary(items: Vec<B>) -> Vec<u8> {
        let mut out = Vec::new();
        write(&items, &mut out);
        out.push(8);
        out
    }

    fn named<'a>(english: &'a str) -> B<'a> {
        B::Map("name", vec![B::Str("english", english), B::Str("token", "#x")])
    }

    #[test]
    fn reads_a_steam_install() {
        let dir = std::env::temp_dir().join(format!("pane-steam-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib2 = dir.join("Lib2");
        for d in [dir.join("steamapps"), lib2.join("steamapps"), dir.join("config/avatarcache"), dir.join("appcache/stats")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(
            dir.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                esc(&dir),
                esc(&lib2)
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("steamapps/appmanifest_620.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal 2\"\n\t\"StateFlags\"\t\t\"4\"\n}\n",
        )
        .unwrap();
        std::fs::write(
            lib2.join("steamapps/appmanifest_228980.acf"),
            "\"AppState\" { \"appid\" \"228980\" \"name\" \"Steamworks Common Redistributables\" \"StateFlags\" \"4\" }",
        )
        .unwrap();
        std::fs::write(
            lib2.join("steamapps/appmanifest_500.acf"),
            "\"AppState\" { \"appid\" \"500\" \"name\" \"Half downloaded\" \"StateFlags\" \"1026\" }",
        )
        .unwrap();

        let me = STEAM_ID_BASE + 42;
        let friend = STEAM_ID_BASE + 99;
        std::fs::write(
            dir.join("config/loginusers.vdf"),
            format!(
                "\"users\" {{ \"{}\" {{ \"PersonaName\" \"Old\" \"MostRecent\" \"0\" }} \"{me}\" {{ \"PersonaName\" \"Me\" \"MostRecent\" \"1\" }} }}",
                STEAM_ID_BASE + 7
            ),
        )
        .unwrap();
        std::fs::write(dir.join(format!("config/avatarcache/{friend}.png")), b"png").unwrap();
        let cfg = dir.join("userdata/42/config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("localconfig.vdf"),
            "\"UserLocalConfigStore\" {\n \"friends\" { \"PersonaName\" \"Me\" \"99\" { \"name\" \"Zed\" \"avatar\" \"abc\" } \"98\" { \"name\" \"amy\" } \"42\" { \"name\" \"Me\" } \"103582791429521408\" { \"name\" \"A group\" } \"97\" { \"name\" \"portal 2\" } \"communitypreferences\" \"x\" }\n \"WebStorage\" { \"user-collections\" \"{\\\"hidden\\\":{\\\"id\\\":\\\"hidden\\\",\\\"added\\\":[400,500],\\\"removed\\\":[500]}}\" }\n \"Software\" { \"Valve\" { \"Steam\" { \"Apps\" { \"620\" { \"LastPlayed\" \"1710000000\" \"Playtime\" \"95\" } \"400\" { \"LastPlayed\" \"1600000000\" } \"10\" { \"cloud\" { } } } } } } }",
        )
        .unwrap();

        // Portal 2's achievements: three in one block; two unlocked, one with a time.
        let schema = binary(vec![B::Map(
            "620",
            vec![
                B::Str("gamename", "Portal 2"),
                B::Map(
                    "stats",
                    vec![B::Map(
                        "1",
                        vec![
                            B::Str("type", "4"),
                            B::Map(
                                "bits",
                                vec![
                                    B::Map(
                                        "0",
                                        vec![
                                            B::Str("name", "ACH_A"),
                                            B::Map("display", vec![named("Wake Up Call"), B::Map("desc", vec![B::Str("english", "Survive")])]),
                                        ],
                                    ),
                                    B::Map("1", vec![B::Str("name", "ACH_B"), B::Map("display", vec![named("Old one")])]),
                                    B::Map("2", vec![B::Str("name", "ACH_C")]),
                                ],
                            ),
                        ],
                    )],
                ),
            ],
        )]);
        std::fs::write(dir.join("appcache/stats/UserGameStatsSchema_620.bin"), schema).unwrap();
        let progress = binary(vec![B::Map(
            "cache",
            vec![
                B::Int("crc", 1),
                B::Map("1", vec![B::Int("data", 0b011), B::Map("AchievementTimes", vec![B::Int("0", 1710000500)])]),
            ],
        )]);
        std::fs::write(dir.join("appcache/stats/UserGameStats_42_620.bin"), progress).unwrap();
        // An uninstalled game, named only by its schema.
        std::fs::write(
            dir.join("appcache/stats/UserGameStatsSchema_400.bin"),
            binary(vec![B::Map("400", vec![B::Str("gamename", "Portal")])]),
        )
        .unwrap();

        // Games.
        let libs = library_dirs(&dir);
        assert_eq!(libs.len(), 2);
        let games: Vec<_> = installed_games(&libs).into_iter().map(|g| (g.appid, g.name)).collect();
        assert_eq!(games, vec![(620, "Portal 2".to_string())]);
        assert_eq!(current_user(&dir).unwrap(), (me, "Me".to_string()));
        let config = local_config(&dir, me).unwrap();
        let p = played(&config);
        assert_eq!(p.get(&620), Some(&(1710000000, 95)));
        assert!(!p.contains_key(&10));

        // Friends: by name, without the user themselves, groups, or games' names.
        let games = HashSet::from(["portal 2".to_string()]);
        let f: Vec<_> = friends(&dir, &config, me, &games).into_iter().map(|f| (f.name, f.has_avatar)).collect();
        assert_eq!(f, vec![("amy".to_string(), false), ("Zed".to_string(), true)]);

        // Hidden games: from localconfig, until the cloud storage file says otherwise.
        assert_eq!(hidden_games(&dir, Some(&config), me), HashSet::from([400]));
        let cloud = dir.join("userdata/42/config/cloudstorage");
        std::fs::create_dir_all(&cloud).unwrap();
        std::fs::write(
            cloud.join("cloud-storage-namespace-1.json"),
            r#"[["user-collections.fav",{"key":"user-collections.fav"}],["user-collections.hidden",{"key":"user-collections.hidden","value":"{\"id\":\"hidden\",\"added\":[620,10],\"removed\":[]}"}]]"#,
        )
        .unwrap();
        assert_eq!(hidden_games(&dir, Some(&config), me), HashSet::from([620, 10]));

        // Achievements (none of hidden games).
        let names = HashMap::from([(620, "Portal 2".to_string())]);
        assert!(recent_achievements(&dir, 42, &names, &HashSet::from([620])).is_empty());
        let a = recent_achievements(&dir, 42, &names, &HashSet::new());
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].name.as_str(), a[0].description.as_str(), a[0].unlocked), ("Wake Up Call", "Survive", 1710000500));
        assert_eq!((a[0].game_unlocked, a[0].game_total), (2, 3));

        // The uninstalled game's name.
        let schema = read_binary_vdf(&schema_file(&dir, 400)).unwrap();
        assert_eq!(schema_root(&schema, 400).unwrap().str("gamename"), Some("Portal"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod appinfo_tests {
    use super::*;

    /// A version 29 appinfo.vdf: entries whose keys are numbers into a table at the end.
    #[test]
    fn reads_app_names_from_appinfo() {
        let keys = ["appinfo", "common", "name", "type"];
        let entry = |appid: u32, name: &str| {
            let mut kv = Vec::new();
            let key = |kv: &mut Vec<u8>, kind: u8, k: u32| {
                kv.push(kind);
                kv.extend_from_slice(&k.to_le_bytes());
            };
            key(&mut kv, 0, 0); // appinfo {
            key(&mut kv, 0, 1); //   common {
            key(&mut kv, 1, 2); //     name
            kv.extend_from_slice(name.as_bytes());
            kv.push(0);
            key(&mut kv, 1, 3); //     type
            kv.extend_from_slice(b"Game\0");
            kv.extend_from_slice(&[8, 8, 8]);
            let mut e = Vec::new();
            e.extend_from_slice(&appid.to_le_bytes());
            let header = [0u8; 4 + 4 + 8 + 20 + 4 + 20];
            e.extend_from_slice(&((header.len() + kv.len()) as u32).to_le_bytes());
            e.extend_from_slice(&header);
            e.extend_from_slice(&kv);
            e
        };
        let mut data = Vec::new();
        data.extend_from_slice(&0x07564429u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0i64.to_le_bytes()); // table offset, filled in below
        data.extend(entry(10, "Counter-Strike"));
        data.extend(entry(570, "Dota 2"));
        data.extend(entry(730, "Counter-Strike 2"));
        data.extend_from_slice(&0u32.to_le_bytes());
        let offset = data.len() as i64;
        data[8..16].copy_from_slice(&offset.to_le_bytes());
        data.extend_from_slice(&(keys.len() as u32).to_le_bytes());
        for k in keys {
            data.extend_from_slice(k.as_bytes());
            data.push(0);
        }

        let names = read_app_names(&data, &HashSet::from([570, 730, 999]));
        assert_eq!(names.len(), 2);
        assert_eq!(names[&570], "Dota 2");
        assert_eq!(names[&730], "Counter-Strike 2");
    }
}
