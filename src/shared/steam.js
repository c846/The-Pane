// Steam, shared by the Steam widgets (on either surface). Everything comes
// from the files Steam keeps on this PC (steam.rs); nothing is fetched online.
//
//   Steam.library()        Promise of { found, user: {id, name}?, games }:
//                          each game { appid, name, installed, lastPlayed,
//                          playtime } (lastPlayed in Unix seconds, playtime
//                          in minutes), by name
//   Steam.friends()        Promise of { live, friends, invites } (see
//                          steam_friends in steam.rs), or null if no one has
//                          signed in to Steam here; "steam-live" says when it changes
//   Steam.dismissInvite(invite)
//   Steam.achievements()   Promise of recent achievements, newest first, or null
//   Steam.open(action, {appid, steamid, lobby, server})   hand something to Steam
//   Steam.play(game)
//   Steam.menuFor(game)    right-click options for a game
//   Steam.art(img, appid, kind, onMissing)  a game's artwork ("header" or
//                          "portrait") from Steam's cache; onMissing() if
//                          Steam hasn't saved any
//   Steam.avatar(img, steamid, onMissing)   a friend's avatar, likewise
//   Steam.tile(game, sub)  a game as a button: its header art (or its name,
//                          without art), and `sub` text under it
//   Steam.ago(seconds)     "3 hours ago"
//   Steam.hours(minutes)   "12.5 hours"
window.Steam = (() => {
  const { invoke } = window.__TAURI__.core;

  function el(tag, className, text) {
    const e = document.createElement(tag);
    if (className) e.className = className;
    if (text != null) e.textContent = text;
    return e;
  }

  let pendingLibrary = null;
  function library() {
    pendingLibrary ??= invoke("steam_library")
      .catch((err) => {
        console.error("Could not read Steam's library", err);
        return { found: false, user: null, games: [] };
      })
      .finally(() => (pendingLibrary = null));
    return pendingLibrary;
  }

  const friends = () => invoke("steam_friends").catch(() => null);
  const dismissInvite = (invite) => invoke("steam_dismiss_invite", { lobby: invite.lobby }).catch(() => {});
  const achievements = () => invoke("steam_achievements").catch(() => null);

  function open(action, { appid = null, steamid = null, lobby = null, server = null } = {}) {
    invoke("steam_open", { action, appid, steamid, lobby, server }).catch((err) => console.error("Could not open Steam", err));
  }

  const play = (game) => open("play", { appid: game.appid });

  function menuFor(game) {
    return [
      { label: game.installed ? "Play" : "Install", action: () => play(game) },
      { separator: true },
      { label: "Show in library", action: () => open("details", { appid: game.appid }) },
      { label: "Store page", action: () => open("store", { appid: game.appid }) },
    ];
  }

  // ---- Pictures from Steam's cache -------------------------------------------------

  // key -> Promise of a blob URL (or null). Kept while the window is open:
  // there are only so many games and friends.
  const pictures = new Map();

  function picture(key, command, args) {
    if (!pictures.has(key)) {
      pictures.set(
        key,
        invoke(command, args)
          .then((bytes) => (bytes?.byteLength ? URL.createObjectURL(new Blob([bytes])) : null))
          .catch(() => null),
      );
    }
    return pictures.get(key);
  }

  function show(img, url, onMissing) {
    img.alt = "";
    img.classList.add("steam-art", "loading");
    url.then((src) => {
      if (!src) {
        img.hidden = true;
        onMissing?.();
        return;
      }
      img.onload = () => img.classList.remove("loading");
      img.onerror = () => {
        img.hidden = true;
        onMissing?.();
      };
      img.src = src;
    });
  }

  const art = (img, appid, kind = "header", onMissing = null) =>
    show(img, picture(`art:${appid}:${kind}`, "steam_art", { appid, kind }), onMissing);

  const avatar = (img, steamid, onMissing = null) =>
    show(img, picture(`avatar:${steamid}`, "steam_avatar", { steamid }), onMissing);

  function tile(game, sub = "") {
    const button = el("button", "steam-tile");
    button.type = "button";
    button.title = game.installed ? game.name : `${game.name} (not installed)`;
    const frame = el("span", "steam-tile-art");
    const img = el("img");
    const name = el("span", "steam-tile-fallback", game.name);
    name.hidden = true;
    art(img, game.appid, "header", () => (name.hidden = false));
    frame.append(img, name);
    button.append(frame);
    if (sub) button.append(el("span", "steam-tile-sub", sub));
    if (!game.installed) button.classList.add("not-installed");
    button.addEventListener("click", () => play(game));
    button.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      window.Menu.open({ x: e.clientX, y: e.clientY }, menuFor(game));
    });
    return button;
  }

  // ---- Words ---------------------------------------------------------------------

  function ago(seconds) {
    if (!seconds) return "";
    const s = Date.now() / 1000 - seconds;
    const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"} ago`;
    if (s < 60) return "Just now";
    if (s < 3600) return plural(Math.floor(s / 60), "minute");
    if (s < 86400) return plural(Math.floor(s / 3600), "hour");
    if (s < 2 * 86400) return "Yesterday";
    if (s < 7 * 86400) return plural(Math.floor(s / 86400), "day");
    const date = new Date(seconds * 1000);
    const thisYear = date.getFullYear() === new Date().getFullYear();
    return date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: thisYear ? undefined : "numeric" });
  }

  function hours(minutes) {
    if (!minutes) return "";
    if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"}`;
    const h = minutes / 60;
    const text = h < 10 ? h.toFixed(1).replace(/\.0$/, "") : Math.round(h).toLocaleString();
    return `${text} hour${text === "1" ? "" : "s"}`;
  }

  return { library, friends, dismissInvite, achievements, open, play, menuFor, art, avatar, tile, ago, hours };
})();
