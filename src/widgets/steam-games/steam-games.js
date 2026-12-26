// Steam games: every Steam game installed on this PC, A to Z, as its header
// art (or its name, for a game without art). Click one to play it;
// right-click to show it in the library or the store. Scrolls when there are
// more than fit. Read from Steam's own files, so it needs no setup.
Widgets.define({
  kind: "steam-games",
  name: "Steam games",
  description: "Your installed Steam games. Click one to play it.",
  sizes: [
    [3, 2],
    [3, 1],
    [2, 1],
    [2, 2],
    [4, 2],
    [6, 2],
    [3, 3],
    [4, 3],
    [6, 3],
  ],

  create(body, ctx) {
    const { el } = Widgets;
    const REFRESH_MS = 5 * 60 * 1000;

    const count = el("span", "steam-count");
    const head = el("h3", "group-label steam-head");
    head.append(el("span", "", "Steam games"), count);
    const grid = el("div", "steam-grid steam-scroll");
    body.append(head, grid);

    let lib = null;
    let shownKey = "";

    function render() {
      if (!lib) return;
      const games = lib.games.filter((g) => g.installed);
      // One column per cell of width.
      grid.style.gridTemplateColumns = `repeat(${Math.max(1, ctx.size.w)}, minmax(0, 1fr))`;
      const key = games.map((g) => g.appid).join(",");
      if (key === shownKey) return;
      shownKey = key;
      count.textContent = games.length ? String(games.length) : "";
      if (!lib.found) {
        grid.replaceChildren(el("p", "widget-message steam-message", "Steam isn't installed on this PC."));
      } else if (!games.length) {
        grid.replaceChildren(el("p", "widget-message steam-message", "Steam games you install show up here."));
      } else {
        grid.replaceChildren(...games.map((g) => Steam.tile(g)));
      }
    }

    async function refresh() {
      lib = await Steam.library();
      render();
    }

    ctx.every(REFRESH_MS, refresh);
    refresh();

    return { resized: render };
  },
});
