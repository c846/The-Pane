// The on-screen keyboard: one layout and look, used in two places.
//   In the pane (pad.js): types into a text box on the page.
//   Floating over other apps (keyboard.html, osk.rs): types into the app
//   in front, in the controller's mouse mode.
//
// const kb = OnScreenKeyboard.create({ onText(text), onKey(name), onClose() })
//   kb.root          the element; put it wherever it should show
//   kb.reset()       start afresh: Shift off, "q" picked
//   kb.handle(a)     a controller press ("pad" event), for both alike:
//                      D-pad    move between keys     A        press the key
//                      B        close                 X        backspace
//                      Y        space                 LB / RB  move the text cursor
//   kb.hints         the button hints for the above, as [buttons, label]
// onKey gets: backspace, enter, tab, left, right, up, down.
// Keys can also be clicked; they never take focus.
window.OnScreenKeyboard = (() => {
  // [plain, shifted] for characters; { key, label, wide } for the rest.
  const ROWS = [
    ["`~", "1!", "2@", "3#", "4$", "5%", "6^", "7&", "8*", "9(", "0)", "-_", "=+", { key: "backspace", label: "⌫", wide: 1.6 }],
    [{ key: "tab", label: "Tab", wide: 1.4 }, ..."qwertyuiop".split(""), "[{", "]}", "\\|"],
    [{ key: "caps", label: "Caps", wide: 1.7 }, ..."asdfghjkl".split(""), ";:", "'\"", { key: "enter", label: "Enter", wide: 1.9 }],
    [{ key: "shift", label: "⇧ Shift", wide: 2.2 }, ..."zxcvbnm".split(""), ",<", ".>", "/?", { key: "shift", label: "⇧ Shift", wide: 2.2 }],
    [
      { key: "close", label: "Close", wide: 1.6 },
      { key: "space", label: "Space", wide: 7 },
      { key: "left", label: "←", wide: 1 },
      { key: "right", label: "→", wide: 1 },
      { key: "up", label: "↑", wide: 1 },
      { key: "down", label: "↓", wide: 1 },
    ],
  ];

  const HINTS = [
    ["A", "Type"],
    ["B", "Close"],
    ["X", "Delete"],
    ["Y", "Space"],
    ["LB RB", "Move cursor"],
  ];

  const centre = (r) => ({ x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });

  function create({ onText, onKey, onClose }) {
    const root = document.createElement("div");
    root.className = "kb";
    let shift = false;
    let caps = false;
    let current = null;
    const charKeys = []; // { button, spec }
    const modKeys = { shift: [], caps: [] };

    function charFor(spec) {
      const plain = spec[0];
      const shifted = spec[1] ?? plain.toUpperCase();
      const isLetter = plain.toUpperCase() !== plain;
      // Caps only affects letters; with Shift as well they go back to lower case.
      const upper = isLetter ? shift !== caps : shift;
      return upper ? shifted : plain;
    }

    function relabel() {
      for (const k of charKeys) k.button.textContent = charFor(k.spec);
      for (const b of modKeys.shift) b.classList.toggle("on", shift);
      for (const b of modKeys.caps) b.classList.toggle("on", caps);
    }

    function press(spec) {
      if (typeof spec !== "object") {
        onText(charFor(spec));
        if (shift) {
          shift = false;
          relabel();
        }
        return;
      }
      switch (spec.key) {
        case "shift":
          shift = !shift;
          relabel();
          break;
        case "caps":
          caps = !caps;
          relabel();
          break;
        case "space":
          onText(" ");
          break;
        case "close":
          onClose();
          break;
        default:
          onKey(spec.key);
      }
    }

    for (const row of ROWS) {
      const line = document.createElement("div");
      line.className = "kb-row";
      for (const spec of row) {
        const b = document.createElement("button");
        b.type = "button";
        b.tabIndex = -1;
        b.className = "kb-key";
        if (typeof spec === "object") {
          b.textContent = spec.label;
          b.style.flexGrow = spec.wide;
          b.classList.add("kb-special");
          if (modKeys[spec.key]) modKeys[spec.key].push(b);
        } else {
          charKeys.push({ button: b, spec });
        }
        // Clicking a key mustn't take focus from what's being typed into.
        b.addEventListener("pointerdown", (e) => e.preventDefault());
        b.addEventListener("click", () => press(spec));
        line.append(b);
      }
      root.append(line);
    }
    relabel();

    function pick(b) {
      current?.classList.remove("kb-current");
      current = b;
      current?.classList.add("kb-current");
    }

    const firstKey = () => charKeys.find((k) => k.spec === "q").button;

    // The nearest key in direction `dir`. Left and right stay in the row
    // (wrapping around at its ends); up and down go to the key most nearly
    // above or below.
    function nearest(dir) {
      if (!current) return firstKey();
      const horizontal = dir === "left" || dir === "right";
      const sign = dir === "right" || dir === "down" ? 1 : -1;
      if (horizontal) {
        const row = [...current.parentElement.children];
        const i = row.indexOf(current);
        return row[(i + sign + row.length) % row.length];
      }
      const rows = [...root.children];
      const next = rows[rows.indexOf(current.parentElement) + sign];
      if (!next) return current;
      const x = centre(current.getBoundingClientRect()).x;
      let best = null;
      let bestDist = Infinity;
      for (const k of next.children) {
        const r = k.getBoundingClientRect();
        const dist = x < r.left ? r.left - x : x > r.right ? x - r.right : 0;
        if (dist < bestDist) [best, bestDist] = [k, dist];
      }
      return best;
    }

    function handle(action) {
      switch (action) {
        case "up":
        case "down":
        case "left":
        case "right":
          pick(nearest(action));
          break;
        case "accept":
          if (!current) pick(firstKey());
          current.click();
          break;
        case "back":
          onClose();
          break;
        case "context":
          onKey("backspace");
          break;
        case "options":
          onText(" ");
          break;
        case "prevTab":
          onKey("left");
          break;
        case "nextTab":
          onKey("right");
          break;
      }
    }

    function reset() {
      shift = false;
      relabel();
      pick(firstKey());
    }

    return { root, reset, handle, hints: HINTS };
  }

  return { create };
})();
