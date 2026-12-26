// Steam friends: invites to friends' games first, then who's playing what,
// who's online, and everyone else, each with their avatar. A friend in a
// lobby or on a server that can be joined gets a Join button; click a friend
// for their other options (message, profile, the game's store page).
//
// Online status, games and invites come from the running Steam client
// (steam_live.rs), and update as they change. With Steam closed, the friends
// it saved on this PC are listed by name. Nothing goes online: Steam does.
Widgets.define({
  kind: "steam-friends",
  name: "Steam friends",
  description: "Your Steam friends, what they're playing, and invites to their games.",
  sizes: [
    [3, 2],
    [2, 2],
    [3, 3],
    [2, 3],
    [3, 4],
    [4, 3],
  ],

  create(body, ctx) {
    const { el } = Widgets;
    // Steam says when anything changes ("steam-live"); this only catches up
    // the "… ago" times, and covers Steam starting or closing.
    const REFRESH_MS = 60 * 1000;
    const STATES = ["Offline", "Online", "Busy", "Away", "Snooze", "Looking to trade", "Looking to play"];

    let shownKey = null;

    const lower = (text) => text.replace(/^[A-Z]/, (c) => c.toLowerCase());
    const canJoin = (f) => !!((f.lobby && f.appid) || f.server);

    function join(f) {
      if (f.lobby && f.appid) Steam.open("join", { appid: f.appid, lobby: f.lobby, steamid: f.id });
      else if (f.server) Steam.open("connect", { server: f.server });
    }

    function status(f, live) {
      if (!live) return "";
      if (f.playing) return f.appid ? `Playing ${f.game ?? "a game"}` : "Playing a non-Steam game";
      return STATES[f.state ?? 0] ?? "Online";
    }

    function avatar(id, name, hasAvatar) {
      const box = el("span", "steam-avatar");
      box.textContent = [...name][0]?.toUpperCase() ?? "";
      if (hasAvatar) {
        const img = el("img");
        Steam.avatar(img, id, () => img.remove());
        box.append(img);
      }
      return box;
    }

    function menu(f) {
      const items = [
        { label: "Send message", action: () => Steam.open("chat", { steamid: f.id }) },
        { label: "View profile", action: () => Steam.open("profile", { steamid: f.id }) },
      ];
      if (canJoin(f)) items.push({ label: "Join game", action: () => join(f) });
      if (f.appid) items.push({ label: `${f.game ?? "Game"} store page`, action: () => Steam.open("store", { appid: f.appid }) });
      items.push({ separator: true }, { label: "Open friends list", action: () => Steam.open("friends") });
      return items;
    }

    function row(f, live) {
      const kind = !live ? "unknown" : f.playing ? "in-game" : f.state ? "online" : "offline";
      const item = el("div", `steam-friend ${kind}`);
      const main = el("button", "steam-row steam-friend-main");
      main.type = "button";
      const text = el("span", "steam-row-text");
      text.append(el("span", "steam-row-name", f.name));
      const line = status(f, live);
      if (line) text.append(el("span", "steam-dim", line));
      main.title = line ? `${f.name}: ${line}` : f.name;
      main.setAttribute("aria-haspopup", "menu");
      main.append(avatar(f.id, f.name, f.hasAvatar), text);
      main.addEventListener("click", (e) => window.Menu.open({ anchor: main, keyboard: e.detail === 0 }, menu(f)));
      main.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        window.Menu.open({ x: e.clientX, y: e.clientY }, menu(f));
      });
      item.append(main);
      if (canJoin(f)) {
        const button = el("button", "button glass steam-join", "Join");
        button.type = "button";
        button.title = `Join ${f.name} in ${f.game ?? "their game"}`;
        button.addEventListener("click", () => join(f));
        item.append(button);
      }
      return item;
    }

    function inviteRow(invite) {
      const item = el("div", "steam-invite");
      const who = invite.name || "A friend";
      const text = el("span", "steam-row-text");
      text.append(el("span", "steam-row-name", `${who} invited you`));
      text.append(el("span", "steam-dim", [invite.game, Steam.ago(invite.at)].filter(Boolean).join(" · ")));
      const accept = el("button", "button glass steam-join", "Join");
      accept.type = "button";
      accept.title = `Join ${who}${invite.game ? ` in ${invite.game}` : ""}`;
      accept.addEventListener("click", () => {
        Steam.open("join", { appid: invite.appid, lobby: invite.lobby, steamid: invite.from });
        Steam.dismissInvite(invite);
      });
      const dismiss = el("button", "steam-dismiss");
      dismiss.type = "button";
      dismiss.title = "Dismiss";
      dismiss.setAttribute("aria-label", `Dismiss ${who}'s invite`);
      dismiss.addEventListener("click", () => Steam.dismissInvite(invite));
      item.append(avatar(invite.from, who, invite.hasAvatar), text, accept, dismiss);
      return item;
    }

    function show(data) {
      // The times ("3 minutes ago") move on too.
      const key = data === null ? "none" : JSON.stringify([data, data.invites.map((i) => Steam.ago(i.at))]);
      if (key === shownKey) return;
      shownKey = key;

      const head = el("h3", "group-label steam-head");
      head.append(el("span", "", "Friends"));
      if (data === null) {
        body.replaceChildren(head, el("p", "widget-message steam-message", "Sign in to Steam on this PC to see your friends."));
        return;
      }
      const { live, friends, invites } = data;
      const online = live ? friends.filter((f) => f.playing || f.state) : [];
      head.append(el("span", "steam-count", live ? `${online.length} online` : friends.length ? "Steam is closed" : ""));
      if (!friends.length && !invites.length) {
        const text = live ? "You don't have any Steam friends yet." : "Your Steam friends show up here once Steam has loaded them.";
        body.replaceChildren(head, el("p", "widget-message steam-message", text));
        return;
      }

      const list = el("div", "steam-list steam-scroll");
      if (invites.length) {
        list.append(el("h4", "steam-subhead", "Invites"), ...invites.map(inviteRow));
      }
      if (live) {
        const offline = friends.filter((f) => !f.playing && !f.state);
        if (invites.length && online.length) list.append(el("h4", "steam-subhead", "Online"));
        list.append(...online.map((f) => row(f, true)));
        if (offline.length) list.append(el("h4", "steam-subhead", `Offline (${offline.length})`), ...offline.map((f) => row(f, true)));
      } else {
        list.append(...friends.map((f) => row(f, false)));
      }
      body.replaceChildren(head, list);
    }

    async function refresh() {
      show(await Steam.friends());
    }

    ctx.listen("steam-live", refresh);
    ctx.every(REFRESH_MS, refresh);
    refresh();
  },
});
