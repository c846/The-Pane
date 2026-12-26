// Steam achievements: the newest unlocked, each with what it's for, the game
// (and its art), how far through that game's achievements you are, and
// when. Click one to see the game in Steam's library, achievements and all.
// Scrolls when there are more than fit.
//
// Read from the stats Steam keeps on this PC for the games played here, so
// nothing goes online.
Widgets.define({
  kind: "steam-achievements",
  name: "Steam achievements",
  description: "The achievements you unlocked last on Steam.",
  sizes: [
    [3, 2],
    [3, 1],
    [4, 2],
    [3, 3],
    [5, 2],
    [4, 3],
    [5, 3],
  ],

  create(body, ctx) {
    const { el } = Widgets;
    const REFRESH_MS = 60 * 1000;

    let shownKey = null;

    function row(a) {
      const button = el("button", "steam-row steam-achievement");
      button.type = "button";
      button.title = `${a.name}${a.description ? `: ${a.description}` : ""}`;
      const thumb = el("span", "steam-row-thumb");
      const img = el("img");
      Steam.art(img, a.appid, "header", () => thumb.classList.add("missing"));
      thumb.append(img);
      const text = el("span", "steam-row-text");
      text.append(el("span", "steam-row-name", a.name));
      if (a.description) text.append(el("span", "steam-achievement-description", a.description));
      const progress = a.gameTotal ? `${a.gameUnlocked}/${a.gameTotal}` : "";
      text.append(el("span", "steam-dim", [a.game, progress, Steam.ago(a.unlocked)].filter(Boolean).join(" · ")));
      button.append(thumb, text);
      button.addEventListener("click", () => Steam.open("details", { appid: a.appid }));
      return button;
    }

    function show(list) {
      // The times ("3 hours ago") move on too.
      const key = list === null ? "none" : JSON.stringify(list.map((a) => [a.appid, a.name, a.gameUnlocked, Steam.ago(a.unlocked)]));
      if (key === shownKey) return;
      shownKey = key;

      const head = el("h3", "group-label steam-head", "Achievements");
      if (list === null) {
        body.replaceChildren(head, el("p", "widget-message steam-message", "Sign in to Steam on this PC to see your achievements."));
      } else if (!list.length) {
        body.replaceChildren(head, el("p", "widget-message steam-message", "Achievements you unlock in games on this PC show up here."));
      } else {
        const box = el("div", "steam-list steam-scroll");
        box.append(...list.map(row));
        body.replaceChildren(head, box);
      }
    }

    async function refresh() {
      show(await Steam.achievements());
    }

    ctx.every(REFRESH_MS, refresh);
    refresh();
  },
});
