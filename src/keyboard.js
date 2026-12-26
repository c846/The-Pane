// The floating keyboard (osk.rs): the pane's on-screen keyboard
// (shared/keyboard.js), typing into whatever app is in front.
//
// Click keys with the mouse (or mouse mode's cursor), or use the controller,
// whose presses gamepad.rs passes on as "pad" events while it shows (the
// same buttons as in the pane: A types, B closes, X deletes, Y is space,
// LB / RB move the text cursor). RT and LT still click.
(() => {
  const { invoke } = window.__TAURI__.core;
  // Only events sent to this window: a plain listen() would also get the
  // controller presses gamepad.rs sends the pane.
  const self = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();
  const listen = self.listen.bind(self);
  const panel = document.getElementById("panel");

  const kb = window.OnScreenKeyboard.create({
    onText: (text) => invoke("osk_type", { text }),
    onKey: (key) => invoke("osk_key", { key }),
    onClose: () => invoke("osk_close"),
  });
  panel.prepend(kb.root);

  listen("pad", ({ payload }) => kb.handle(payload));

  // Each time it's shown: start on "q", with Shift off.
  listen("osk-shown", () => kb.reset());
  kb.reset();

  // Button hints (as in the pane), plus the triggers clicking.
  const hints = document.getElementById("kb-hints");
  for (const [buttons, label] of [...kb.hints, ["RT", "Click"]]) {
    const hint = document.createElement("span");
    hint.className = "pad-hint";
    for (const name of buttons.split(" ")) {
      const b = document.createElement("span");
      b.className = `pad-button pad-button-${name.toLowerCase()}`;
      b.textContent = name;
      hint.append(b);
    }
    const text = document.createElement("span");
    text.className = "pad-hint-label";
    text.textContent = label;
    hint.append(text);
    hints.append(hint);
  }

  document.addEventListener("contextmenu", (e) => e.preventDefault());
})();
