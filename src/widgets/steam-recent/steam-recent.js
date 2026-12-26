// Recently played (Steam): the games last played on this PC, newest first,
// including ones since uninstalled (clicking one of those installs it).
//
//   one row tall   a tile per cell: header art, and when it was played
//   taller         the last game played, large, with its time on record and
//                  a Play button; the rest listed under it (scrolls)
//
// Read from Steam's own files, so it needs no setup.
Widgets.define({
  kind: "steam-recent",
  name: "Recently played",
  description: "The Steam games you played last.",
  sizes: [
    [3, 1],
    [2, 1],
    [4, 1],
    [6, 1],
    [3, 2],
    [4, 2],
    [5, 2],
    [3, 3],
  ],

  create(body, ctx) {
    const { el } = Widgets;
    const REFRESH_MS = 2 * 60 * 1000;
    const KEPT = 12;

    let lib = null;
    let shownKey = "";

    const recent = () =>
      lib.games
        .filter((g) => g.lastPlayed > 0)
        .sort((a, b) => b.lastPlayed - a.lastPlayed)
        .slice(0, KEPT);

    function tiles(games) {
      const { w } = ctx.size;
      const box = el("div", "steam-recent-tiles");
      box.style.gridTemplateColumns = `repeat(${w}, minmax(0, 1fr))`;
      const list = games.slice(0, w).map((g) => Steam.tile(g, Steam.ago(g.lastPlayed)));
      while (list.length < w) {
        const empty = el("div", "steam-tile-empty");
        empty.setAttribute("aria-hidden", "true");
        list.push(empty);
      }
      box.append(...list);
      return box;
    }

    function hero(game) {
      const card = el("div", "steam-hero");
      const art = Steam.tile(game);
      art.classList.add("steam-hero-art");
      const info = el("div", "steam-hero-info");
      info.append(el("span", "steam-hero-name", game.name));
      // "3 hours ago", "yesterday"; or a date: "on Dec 3".
      const when = Steam.ago(game.lastPlayed);
      const relative = /ago$|^Yesterday$|^Just now$/.test(when);
      info.append(el("span", "steam-dim", `Last played ${relative ? when.replace(/^[A-Z]/, (c) => c.toLowerCase()) : `on ${when}`}`));
      if (game.playtime) info.append(el("span", "steam-dim", `${Steam.hours(game.playtime)} on record`));
      const play = el("button", "button glass steam-play", game.installed ? "Play" : "Install");
      play.type = "button";
      play.addEventListener("click", () => Steam.play(game));
      info.append(play);
      card.append(art, info);
      return card;
    }

    function row(game) {
      const button = el("button", "steam-row");
      button.type = "button";
      button.title = game.name;
      const thumb = el("span", "steam-row-thumb");
      const img = el("img");
      Steam.art(img, game.appid, "header", () => thumb.classList.add("missing"));
      thumb.append(img);
      const text = el("span", "steam-row-text");
      text.append(el("span", "steam-row-name", game.name));
      text.append(el("span", "steam-dim", [Steam.ago(game.lastPlayed), game.installed ? "" : "Not installed"].filter(Boolean).join(" · ")));
      button.append(thumb, text);
      button.addEventListener("click", () => Steam.play(game));
      button.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        window.Menu.open({ x: e.clientX, y: e.clientY }, Steam.menuFor(game));
      });
      return button;
    }

    function render(force = false) {
      if (!lib) return;
      const games = recent();
      // Rebuilt only when what it shows would change (the times move on too).
      const key = `${ctx.size.w}x${ctx.size.h}|${games.map((g) => `${g.appid}:${Steam.ago(g.lastPlayed)}`).join(",")}`;
      if (key === shownKey && !force) return;
      shownKey = key;

      const head = el("h3", "group-label steam-head", "Recently played");
      if (!lib.found) return body.replaceChildren(head, el("p", "widget-message steam-message", "Steam isn't installed on this PC."));
      if (!games.length) return body.replaceChildren(head, el("p", "widget-message steam-message", "Games you play on Steam show up here."));
      if (ctx.size.h === 1) return body.replaceChildren(head, tiles(games));
      const list = el("div", "steam-list steam-scroll");
      list.append(...games.slice(1).map(row));
      body.replaceChildren(head, hero(games[0]), list);
    }

    async function refresh() {
      lib = await Steam.library();
      render();
    }

    ctx.every(REFRESH_MS, refresh);
    refresh();

    return { resized: () => render(true) };
  },
});
