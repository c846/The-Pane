// Using the pane with a controller.
//
// gamepad.rs sends "pad" events while the pane (or the overview) is open:
//   up | down | left | right   D-pad or left stick (repeats while held)
//   accept (A)  back (B)  context (X)  options (Y)  prevTab (LB)  nextTab (RB)
//   acceptUp / contextUp       A / X let go
//   leftTrigger / rightTrigger LT / RT (repeat while held)
//
// What they do depends on what's showing, checked in this order:
//   Overview          move between windows, A switches, B closes.
//   On-screen kbd     shared/keyboard.js: A types, B closes, X deletes,
//                     Y space, LB/RB move the text cursor.
//   Menu              up/down, A chooses, B closes.
//   Apps              every app as a tile, under the top bar (whose search
//                     bar filters them); A opens, X options, Y searches
//                     (with the on-screen keyboard), B goes back.
//   Settings dialog   move between its controls, B goes back / closes.
//   Search results    up/down pick, A opens, X options, B clears.
//   The pane          move between the top bar, the search bar and the
//                     widgets. A presses; Y shows Apps; LB/RB jump between
//                     widgets (on every page); B closes the pane. A on a
//                     text box opens the on-screen keyboard. Left / right
//                     past the last widget that way goes to the next page.
//
// Widgets are picked as a whole. A on one goes into it ("uses" it): then the
// D-pad moves between its own controls, and B comes back out. X opens its
// right-click menu. While the layout isn't locked, holding A and moving
// moves the widget around the grid, and holding X and moving resizes it.
// A slider (in a widget, or the widget picked) moves with LT / RT, and with
// left / right once it's the one picked.
//
// The controller's focus is shown as a thin square ring (.pad-focus). It and
// the button hints in the bottom-left corner only show while the controller
// was used last (body.pad-mode); moving the mouse or typing turns that off.
window.Pad = (() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const $ = (id) => document.getElementById(id);
  const sheet = $("sheet");
  const paneEl = document.querySelector(".pane");
  const search = $("search-input");
  const results = $("search-results");
  const widgetLayer = $("pane-widgets");

  const el = (tag, className, text) => {
    const e = document.createElement(tag);
    if (className) e.className = className;
    if (text != null) e.textContent = text;
    return e;
  };

  // ---- Controller mode ---------------------------------------------------------

  function padMode(on) {
    if (document.body.classList.contains("pad-mode") === on) return;
    document.body.classList.toggle("pad-mode", on);
    applyHover();
    hints.update();
  }

  // Real mouse movement or typing hands back to the mouse and keyboard.
  // (Keys this file sends itself are untrusted, so they don't count.)
  window.addEventListener("mousemove", (e) => (e.movementX || e.movementY) && padMode(false), true);
  window.addEventListener("keydown", (e) => e.isTrusted && padMode(false), true);

  // ---- Focus -------------------------------------------------------------------

  const FOCUSABLE = 'button, a[href], input:not([type=hidden]), select, textarea, [tabindex]:not([tabindex="-1"]), [data-pad]';
  let current = null;
  // The widget gone into with A (its controls are what the D-pad moves
  // between), or null.
  let entered = null;
  // A widget held with A ("move") or X ("resize"); `used` once the stick
  // moved it (so letting go doesn't also press it).
  let hold = null;

  const isCard = (t) => !!t?.matches?.(".pane-widgets > .widget");
  const isRange = (t) => !!t?.matches?.('input[type="range"]');
  const isText = (t) => !!t?.matches?.('textarea, input:not([type]), input[type=text], input[type=search]');

  // ---- Hover look --------------------------------------------------------------

  // What the controller is on looks just as if the mouse were over it: every
  // :hover rule in the page's styles is copied as a .pad-hover one, and that
  // class goes on the picked element and everything around it (as :hover
  // would). Widgets' styles load as they're added, so new sheets are copied
  // as they arrive.
  const mirrored = new WeakSet();
  function mirrorSheet(sheet) {
    if (mirrored.has(sheet)) return;
    let rules;
    try {
      rules = sheet.cssRules;
    } catch {
      return; // not loaded yet
    }
    if (!rules) return;
    mirrored.add(sheet);
    const copies = [];
    for (const rule of rules) {
      if (rule instanceof CSSStyleRule && rule.selectorText.includes(":hover")) {
        copies.push(`${rule.selectorText.replaceAll(":hover", ".pad-hover")} { ${rule.style.cssText} }`);
      }
    }
    for (const text of copies) {
      try {
        sheet.insertRule(text, sheet.cssRules.length);
      } catch {
        // A selector this browser can't take as a copy: skip it.
      }
    }
  }
  const mirrorAll = () => [...document.styleSheets].forEach(mirrorSheet);
  mirrorAll();
  new MutationObserver(mirrorAll).observe(document.head, { childList: true });
  document.addEventListener("load", (e) => e.target.tagName === "LINK" && mirrorAll(), true);

  let hovered = [];
  function applyHover() {
    for (const e of hovered) e.classList.remove("pad-hover");
    hovered = [];
    if (!current?.isConnected || !document.body.classList.contains("pad-mode")) return;
    for (let e = current; e && e !== document.body; e = e.parentElement) {
      e.classList.add("pad-hover");
      hovered.push(e);
    }
  }

  // Scroll `target` into view within the nearest container that's meant to
  // scroll (the apps grid, the overview, a long widget). Not scrollIntoView:
  // that scrolls every ancestor, the pane and the sheet included, which
  // don't show scrollbars and would be left shifted (cropped at the top).
  function reveal(target) {
    for (let box = target.parentElement; box && box !== document.body; box = box.parentElement) {
      const style = getComputedStyle(box);
      if (!/(auto|scroll)/.test(style.overflowY) || box.scrollHeight <= box.clientHeight) continue;
      const r = target.getBoundingClientRect();
      const b = box.getBoundingClientRect();
      const margin = 8;
      if (r.top < b.top + margin) box.scrollBy({ top: r.top - b.top - margin, behavior: "smooth" });
      else if (r.bottom > b.bottom - margin) box.scrollBy({ top: r.bottom - b.bottom + margin, behavior: "smooth" });
      return;
    }
  }


  // The pane and its sheet never scroll; put them back if anything did.
  function unshift() {
    sheet.scrollTop = sheet.scrollLeft = 0;
    paneEl.scrollTop = paneEl.scrollLeft = 0;
  }
  function setFocus(target, real = true) {
    current?.classList.remove("pad-focus");
    current = target;
    applyHover();
    if (!target) return;
    target.classList.add("pad-focus");
    if (real) {
      if (target.matches(FOCUSABLE)) target.focus({ preventScroll: true });
      else document.activeElement?.blur();
    }
    reveal(target);
    hints.update();
  }

  function visible(e) {
    if (e.disabled || e.closest("[hidden], [inert], .widget-remove, .widget-resize")) return false;
    const r = e.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    return getComputedStyle(e).visibility !== "hidden";
  }

  function widgetCards() {
    return [...widgetLayer.querySelectorAll(":scope > .widget")].filter(visible).sort((a, b) => {
      const ra = a.getBoundingClientRect();
      const rb = b.getBoundingClientRect();
      return ra.top - rb.top || ra.left - rb.left;
    });
  }

  // Everything in `scope` the controller can land on. On the pane itself
  // widgets count as one target each; their controls only once gone into.
  function targets(scope) {
    const list = [...scope.querySelectorAll(FOCUSABLE)].filter(visible);
    if (!scope.contains(widgetLayer)) return list;
    return [...list.filter((t) => !t.closest(".pane-widgets > .widget")), ...widgetCards()];
  }

  const centre = (r) => ({ x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
  // How far apart two ranges are (0 if they overlap).
  const gap = (a1, a2, b1, b2) => Math.max(0, Math.max(a1, b1) - Math.min(a2, b2));

  // The nearest target from `from` in direction `dir`, preferring ones in
  // line with it.
  function nearest(list, from, dir) {
    const f = from.getBoundingClientRect();
    const fc = centre(f);
    const horizontal = dir === "left" || dir === "right";
    const sign = dir === "right" || dir === "down" ? 1 : -1;
    let best = null;
    let bestScore = Infinity;
    for (const t of list) {
      if (t === from || t.contains(from) || from.contains(t)) continue;
      const r = t.getBoundingClientRect();
      const c = centre(r);
      const ahead = (horizontal ? c.x - fc.x : c.y - fc.y) * sign;
      if (ahead <= 1) continue;
      const along = horizontal
        ? Math.max(0, sign > 0 ? r.left - f.right : f.left - r.right)
        : Math.max(0, sign > 0 ? r.top - f.bottom : f.top - r.bottom);
      const across = horizontal ? gap(f.top, f.bottom, r.top, r.bottom) : gap(f.left, f.right, r.left, r.right);
      const offCentre = horizontal ? Math.abs(c.y - fc.y) : Math.abs(c.x - fc.x);
      const score = along + across * 3 + offCentre * 0.1;
      if (score < bestScore) {
        bestScore = score;
        best = t;
      }
    }
    return best;
  }

  // Move within `scope`; `start` picks where to land if nothing in it has
  // the focus yet. Left / right on a slider move the slider instead.
  function move(dir, scope, start) {
    if (isRange(current) && (dir === "left" || dir === "right")) {
      nudgeSlider(current, dir === "right" ? 1 : -1);
      return;
    }
    const list = targets(scope);
    if (!current || !list.includes(current)) {
      setFocus(start?.(list) ?? list[0] ?? null);
      return;
    }
    const next = nearest(list, current, dir);
    if (next) setFocus(next);
    else if (scope === paneEl) crossPage(dir);
  }

  const topLeftFirst = (a, b) => {
    const ra = a.getBoundingClientRect();
    const rb = b.getBoundingClientRect();
    return ra.top - rb.top || ra.left - rb.left;
  };

  // A synthetic key press, for parts that already handle the keyboard
  // (menus, search results).
  function key(target, k) {
    target.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true }));
  }

  // Open `target`'s right-click menu, as if right-clicked in its middle.
  function contextMenu(target) {
    if (!target) return;
    const c = centre(target.getBoundingClientRect());
    target.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: c.x, clientY: c.y }));
    window.Menu.selectFirst();
  }

  // A: press the focused thing.
  function activate(target) {
    if (!target) return;
    if (isText(target)) {
      keyboard.open(target);
      return;
    }
    target.click();
    // A button that opened a menu: start on its first item.
    window.Menu.selectFirst();
  }

  // ---- Sliders -----------------------------------------------------------------

  function nudgeSlider(slider, by) {
    const min = Number(slider.min || 0);
    const max = Number(slider.max || 100);
    const step = Math.max(Number(slider.step) || 1, (max - min) / 50);
    const value = Math.min(max, Math.max(min, Number(slider.value) + by * step));
    if (value === Number(slider.value)) return;
    slider.value = value;
    slider.dispatchEvent(new Event("input", { bubbles: true }));
    slider.dispatchEvent(new Event("change", { bubbles: true }));
  }

  // The slider the triggers move: the one picked, or the first in the
  // widget picked (or gone into).
  function triggerSlider() {
    if (isRange(current)) return current;
    const card = entered ?? (isCard(current) ? current : null);
    return card?.querySelector('input[type="range"]') ?? null;
  }

  // ---- Widgets -----------------------------------------------------------------

  function enterWidget(card) {
    const inside = targets(card).sort(topLeftFirst);
    if (!inside.length) return; // nothing in it to use
    leaveWidget();
    entered = card;
    card.classList.add("pad-entered");
    setFocus(inside[0]);
  }

  // Back out of the widget gone into (picking it as a whole again).
  function leaveWidget(refocus = false) {
    if (!entered) return;
    const card = entered;
    entered = null;
    card.classList.remove("pad-entered");
    if (refocus && card.isConnected) setFocus(card);
  }

  // LB / RB: the previous or next widget, picked as a whole: page by page,
  // going to the page it's on.
  function jumpWidget(by) {
    const pages = window.PaneWidgets;
    const cards = pages?.cardsInOrder() ?? widgetCards();
    if (!cards.length) return;
    const from = entered ?? current;
    leaveWidget();
    const at = cards.findIndex((c) => c === from || c.contains(from));
    const next = at === -1 ? (by > 0 ? 0 : cards.length - 1) : (at + by + cards.length) % cards.length;
    const page = pages?.pageOf(cards[next]);
    if (page != null) pages.goToPage(page);
    setFocus(cards[next]);
  }

  // Left / right from a widget with none further that way: the next page
  // that way, landing on the widget nearest the side come in from (and in
  // line with the one left, if it can). False if there's no page that way.
  function crossPage(dir) {
    const pages = window.PaneWidgets;
    if (!pages || !isCard(current) || (dir !== "left" && dir !== "right")) return false;
    const fromTop = parseFloat(current.style.top) || 0;
    if (!pages.step(dir === "right" ? 1 : -1)) return false;
    const cards = pages.cardsInOrder().filter((c) => pages.pageOf(c) === pages.page());
    // (Their final places: they're still sliding in.)
    const left = (c) => parseFloat(c.style.left) || 0;
    const side = (c) => (dir === "right" ? left(c) : -(left(c) + (parseFloat(c.style.width) || 0)));
    const score = (c) => side(c) + Math.abs((parseFloat(c.style.top) || 0) - fromTop) * 0.5;
    const best = cards.reduce((a, c) => (a && score(a) <= score(c) ? a : c), null);
    if (best) setFocus(best);
    return true;
  }

  // Start holding a widget with A ("move") or X ("resize"). False if its
  // layout is locked (then the press does its plain job straight away).
  function startHold(kind, card) {
    if (!window.PaneWidgets?.arrange(card, true)) return false;
    hold = { kind, card, used: false };
    card.classList.add("pad-held");
    hints.update();
    return true;
  }

  // Let go of the held widget; returns it if the stick never moved it.
  function endHold(kind) {
    if (!hold || hold.kind !== kind) return null;
    const { card, used } = hold;
    hold = null;
    card.classList.remove("pad-held");
    window.PaneWidgets?.arrange(card, false);
    hints.update();
    return used || !card.isConnected ? null : card;
  }

  function moveHeld(dir) {
    const d = { up: [0, -1], down: [0, 1], left: [-1, 0], right: [1, 0] }[dir];
    hold.used = true;
    if (hold.kind === "move") window.PaneWidgets?.nudge(hold.card, ...d);
    else window.PaneWidgets?.resizeStep(hold.card, ...d);
    // It moved under the ring; keep it in view.
    requestAnimationFrame(() => hold && reveal(hold.card));
  }

  // ---- On-screen keyboard -------------------------------------------------------

  const keyboard = (() => {
    // A popover, so it shows above the settings dialog (which is modal) too.
    const root = el("div", "osk kb-panel glass");
    root.popover = "manual";
    let target = null;
    let valueAtOpen = "";

    const kb = window.OnScreenKeyboard.create({
      onText: (text) => type(text),
      onKey: (name) => {
        switch (name) {
          case "backspace":
            backspace();
            break;
          case "enter":
            if (target?.tagName === "TEXTAREA") type("\n");
            else {
              // Done; and in the search bar, open the app picked.
              const t = target;
              close();
              if (t === search) key(search, "Enter");
            }
            break;
          case "tab":
            close();
            break;
          case "left":
          case "right":
            caret(name === "right" ? 1 : -1);
            break;
        }
      },
      onClose: () => close(),
    });
    root.append(kb.root);
    sheet.append(root);

    function changed() {
      target.dispatchEvent(new Event("input", { bubbles: true }));
    }

    function type(text) {
      if (!target) return;
      const max = target.maxLength > 0 ? target.maxLength : Infinity;
      const start = target.selectionStart ?? target.value.length;
      const end = target.selectionEnd ?? start;
      if (target.value.length - (end - start) + text.length > max) return;
      target.setRangeText(text, start, end, "end");
      changed();
    }

    function backspace() {
      if (!target) return;
      const start = target.selectionStart ?? target.value.length;
      const end = target.selectionEnd ?? start;
      if (start !== end) target.setRangeText("", start, end, "end");
      else if (start > 0) target.setRangeText("", start - 1, start, "end");
      else return;
      changed();
    }

    function caret(by) {
      if (!target) return;
      const at = Math.min(target.value.length, Math.max(0, (target.selectionStart ?? 0) + by));
      target.setSelectionRange(at, at);
    }

    function isOpen() {
      return root.matches(":popover-open");
    }

    function open(input) {
      target = input;
      valueAtOpen = input.value;
      kb.reset();
      // (Shown afresh, so it lands above a dialog opened since.)
      if (isOpen()) root.hidePopover();
      root.showPopover();
      input.focus({ preventScroll: true });
      const end = input.value.length;
      input.setSelectionRange?.(end, end);
      hints.update();
    }

    function close() {
      if (!isOpen()) return;
      root.hidePopover();
      const back = target;
      target = null;
      // Like leaving a text box after typing in it (settings save on "change").
      if (back && back.value !== valueAtOpen) back.dispatchEvent(new Event("change", { bubbles: true }));
      if (back?.isConnected) setFocus(back);
      hints.update();
    }

    return { open, close, handle: kb.handle, isOpen, hints: kb.hints };
  })();

  // ---- Apps ---------------------------------------------------------------------

  const allApps = (() => {
    // In the pane, below its top bar, in place of the widgets. The pane's own
    // search bar filters it.
    const root = el("div", "apps-view");
    root.hidden = true;
    const head = el("div", "apps-head");
    const backButton = el("button", "apps-back");
    backButton.type = "button";
    backButton.title = "Back";
    backButton.setAttribute("aria-label", "Back");
    // A drawn chevron (a text "‹" sits off-centre).
    backButton.innerHTML =
      '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="M10 3 5 8l5 5" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>';
    backButton.addEventListener("click", () => close());
    head.append(backButton, el("h2", "apps-title", "Apps"));
    const grid = el("div", "apps-grid");
    const empty = el("p", "apps-empty", "No apps match.");
    empty.hidden = true;
    root.append(head, grid, empty);
    paneEl.append(root);

    // Kept between opens, so icons don't load again (or flicker) each time.
    const tiles = new Map(); // app id -> { tile, lower }
    let order = "";

    // Icons load as their tiles scroll into view (there can be hundreds), and
    // stay invisible until they have.
    const lazy = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const img = entry.target;
          lazy.unobserve(img);
          window.Icons.load(img.dataset.app, true).then((url) => {
            if (!url) return;
            img.src = url;
            img.classList.add("loaded");
          });
        }
      },
      { root: grid, rootMargin: "200px" },
    );

    function tileFor(app) {
      const tile = el("button", "tile glass app-tile");
      tile.type = "button";
      tile.title = app.name;
      const icon = el("img", "tile-icon apps-icon");
      icon.alt = "";
      icon.dataset.app = app.id;
      tile.append(icon, el("span", "tile-label", app.name));
      tile.addEventListener("click", () => window.AppLists.launch(app));
      tile.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        window.Menu.open({ x: e.clientX, y: e.clientY }, window.AppLists.menuFor(app));
      });
      lazy.observe(icon);
      return tile;
    }

    async function load() {
      let apps = [];
      try {
        apps = await invoke("list_apps");
      } catch (err) {
        console.error("Could not load apps", err);
      }
      apps.sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
      const ids = apps.map((a) => a.id).join("\n");
      if (ids !== order) {
        order = ids;
        const keep = new Set(apps.map((a) => a.id));
        for (const id of tiles.keys()) if (!keep.has(id)) tiles.delete(id);
        for (const app of apps) {
          if (!tiles.has(app.id)) tiles.set(app.id, { tile: tileFor(app), lower: app.name.toLowerCase() });
        }
        grid.replaceChildren(...apps.map((a) => tiles.get(a.id).tile));
      }
      applyFilter();
    }

    function applyFilter() {
      const q = search.value.trim().toLowerCase();
      let shown = 0;
      for (const t of tiles.values()) {
        t.tile.hidden = q !== "" && !t.lower.includes(q);
        if (!t.tile.hidden) shown++;
      }
      empty.hidden = shown > 0;
    }
    search.addEventListener("input", () => !root.hidden && applyFilter());

    const firstTile = () => grid.querySelector(".app-tile:not([hidden])");

    async function open() {
      window.Menu.close();
      leaveWidget();
      window.Search.reset();
      root.hidden = false;
      sheet.classList.add("apps-open");
      // Rise in from the bottom (restarted on every open).
      root.classList.remove("entering");
      void root.offsetWidth;
      root.classList.add("entering");
      grid.scrollTop = 0;
      await load();
      setFocus(firstTile() ?? search);
      unshift();
    }

    function close() {
      if (root.hidden) return;
      keyboard.close();
      root.hidden = true;
      sheet.classList.remove("apps-open");
      unshift();
      window.Search.reset();
      setFocus(search);
    }

    function handle(action) {
      switch (action) {
        case "up":
        case "down":
        case "left":
        case "right":
          move(action, paneEl, () => firstTile());
          break;
        case "accept":
          activate(current);
          break;
        case "back":
          close();
          break;
        case "context":
          if (current?.classList.contains("app-tile")) contextMenu(current);
          break;
        case "options":
          keyboard.open(search);
          break;
        case "prevTab":
        case "nextTab":
          // A page up or down.
          grid.scrollBy({ top: (action === "nextTab" ? 1 : -1) * grid.clientHeight * 0.8, behavior: "smooth" });
          break;
      }
    }

    return { open, close, handle, isOpen: () => !root.hidden };
  })();

  // ---- The settings dialog ------------------------------------------------------

  const openDialog = () => document.querySelector("dialog[open]");

  function handleDialog(dialog, action) {
    const scope = dialog.querySelector("form:not([hidden])") ?? dialog;
    switch (action) {
      case "up":
      case "down":
      case "left":
      case "right":
        move(action, scope);
        break;
      case "accept":
        activate(current);
        break;
      case "back": {
        // From the widget picker or widget packages, back to the settings;
        // otherwise close.
        const back = scope.querySelector(".picker-back");
        if (back) {
          back.click();
          setFocus(null);
        } else {
          dialog.close();
          setFocus($("settings-button"));
        }
        break;
      }
    }
  }

  // ---- The overview ------------------------------------------------------------

  function handleOverview(action) {
    const grid = $("overview-grid");
    const tiles = [...grid.querySelectorAll(":scope > .switcher-item")];
    const selected = grid.querySelector(":scope > .selected") ?? tiles[0];
    switch (action) {
      case "up":
      case "down":
      case "left":
      case "right": {
        const next = selected ? nearest(tiles, selected, action) : tiles[0];
        if (!next) return;
        selected?.classList.remove("selected");
        next.classList.add("selected");
        reveal(next);
        break;
      }
      case "accept":
        selected?.click();
        break;
      case "back":
        invoke("overview_close").catch(console.error);
        break;
    }
  }

  // ---- Search results ----------------------------------------------------------

  const searching = () => current === search && search.value.trim() !== "" && !results.hidden;

  function handleSearch(action) {
    switch (action) {
      case "up":
        key(search, "ArrowUp");
        break;
      case "down":
        key(search, "ArrowDown");
        break;
      case "accept":
        key(search, "Enter");
        break;
      case "back":
        key(search, "Escape"); // clears it
        break;
      case "context":
        contextMenu(results.querySelector('[aria-selected="true"]'));
        break;
      case "options":
        keyboard.open(search);
        break;
      default:
        return false;
    }
    return true;
  }

  // ---- Everything else: the pane itself -----------------------------------------

  function handlePane(action) {
    if (entered && !entered.isConnected) leaveWidget();
    switch (action) {
      case "up":
      case "down":
      case "left":
      case "right":
        if (hold?.card.isConnected) moveHeld(action);
        else move(action, entered ?? paneEl, entered ? null : () => search);
        break;
      case "accept":
        if (isCard(current)) {
          // Held: moves with the stick. Tapped: goes in (on letting go).
          if (!startHold("move", current)) enterWidget(current);
        } else {
          activate(current?.isConnected ? current : search);
        }
        break;
      case "acceptUp": {
        const tapped = endHold("move");
        if (tapped) enterWidget(tapped);
        break;
      }
      case "context":
        if (isCard(current)) {
          if (!startHold("resize", current)) contextMenu(current);
        } else {
          contextMenu(current);
        }
        break;
      case "contextUp": {
        const tapped = endHold("resize");
        if (tapped) contextMenu(tapped);
        break;
      }
      case "back":
        if (entered) leaveWidget(true);
        else invoke("hide_pane");
        break;
      case "options":
        allApps.open();
        break;
      case "prevTab":
        jumpWidget(-1);
        break;
      case "nextTab":
        jumpWidget(1);
        break;
      case "leftTrigger":
      case "rightTrigger": {
        const slider = triggerSlider();
        if (slider) nudgeSlider(slider, action === "rightTrigger" ? 1 : -1);
        break;
      }
    }
  }

  function handleMenu(action) {
    const keys = { up: "ArrowUp", down: "ArrowDown", accept: "Enter", back: "Escape" };
    if (keys[action]) key(document, keys[action]);
  }

  // What's showing, for both input and the button hints.
  function context() {
    if (sheet.dataset.glance === "overview") return "overview";
    if (keyboard.isOpen()) return "keyboard";
    if (window.Menu.isOpen()) return "menu";
    if (allApps.isOpen()) return "apps";
    if (openDialog()) return "dialog";
    if (searching()) return "search";
    return "pane";
  }

  // Only presses sent to this window (a plain listen() would also get the
  // ones gamepad.rs sends the floating keyboard).
  window.__TAURI__.webviewWindow.getCurrentWebviewWindow().listen("pad", ({ payload: action }) => {
    padMode(true);
    // Letting go of A or X ends a hold, whatever else is showing by then.
    if ((action === "acceptUp" || action === "contextUp") && !hold) return;
    switch (context()) {
      case "overview":
        handleOverview(action);
        break;
      case "keyboard":
        keyboard.handle(action);
        break;
      case "menu":
        handleMenu(action);
        break;
      case "apps":
        allApps.handle(action);
        break;
      case "dialog":
        handleDialog(openDialog(), action);
        break;
      case "search":
        if (!handleSearch(action)) handlePane(action);
        break;
      default:
        handlePane(action);
    }
    // Menus and dialogs open and close as a result; show what now applies
    // (again a frame later, for anything that opens asynchronously).
    hints.update();
    requestAnimationFrame(() => hints.update());
  });

  // ---- Button hints -------------------------------------------------------------

  const hints = (() => {
    const bar = el("div", "pad-hints");
    bar.setAttribute("aria-hidden", "true");
    sheet.append(bar);

    function set() {
      switch (context()) {
        case "overview":
          return [["A", "Switch"], ["B", "Close"]];
        case "keyboard":
          return keyboard.hints;
        case "menu":
          return [["A", "Choose"], ["B", "Cancel"]];
        case "apps":
          return [["A", "Open"], ["B", "Back"], ["X", "Options"], ["Y", "Search"], ["LB RB", "Page"]];
        case "dialog":
          return [["A", "Select"], ["B", "Back"]];
        case "search":
          return [["A", "Open"], ["B", "Clear"], ["X", "Options"], ["Y", "Keyboard"]];
      }
      if (hold) return [[hold.kind === "move" ? "A" : "X", "Let go to drop"], ["LS", hold.kind === "move" ? "Move" : "Resize"]];
      const slider = triggerSlider() ? [["LT RT", "Adjust"]] : [];
      if (entered) return [["A", "Select"], ["B", "Back"], ["X", "Options"], ...slider];
      if (isCard(current)) {
        const editable = !window.PaneWidgets?.locked();
        return [
          ["A", editable ? "Use · hold to move" : "Use"],
          ["B", "Close"],
          ["X", editable ? "Options · hold to resize" : "Options"],
          ...slider,
          ["LB RB", "Widgets"],
        ];
      }
      return [["A", "Select"], ["B", "Close"], ["X", "Options"], ["Y", "Apps"], ["LB RB", "Widgets"]];
    }

    let shown = "";
    function update() {
      const hintSet = set();
      const key = JSON.stringify(hintSet);
      if (key === shown) return;
      shown = key;
      bar.replaceChildren(...hintSet.map(([buttons, label]) => render(buttons, label)));
    }

    return { update };
  })();

  // One hint: its button(s), then what it does. (Also used by keyboard.html.)
  function render(buttons, label) {
    const hint = el("span", "pad-hint");
    for (const b of buttons.split(" ")) hint.append(el("span", `pad-button pad-button-${b.toLowerCase()}`, b));
    hint.append(el("span", "pad-hint-label", label));
    return hint;
  }

  // ---- Opening and closing ------------------------------------------------------

  function reset() {
    keyboard.close();
    allApps.close();
    if (hold) endHold(hold.kind);
    leaveWidget();
  }

  listen("pane-opening", () => {
    unshift();
    reset();
    setFocus(search);
  });

  listen("pane-closing", reset);

  listen("overview-open", () => hints.update());

  // Search results come and go as the search changes.
  new MutationObserver(() => hints.update()).observe(results, { attributes: true, attributeFilter: ["hidden"] });

  return { setFocus };
})();
