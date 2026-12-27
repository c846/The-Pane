// The Pane's own settings: wallpaper, weather ZIP code, the widgets in the
// pane and on the desktop (adding them, and locking each layout), and which
// widget packages are on. Changes save as soon as they're made.
//
// Other parts of the pane can read the settings with PaneSettings.get(), or follow
// changes with PaneSettings.onChange(fn) (fn is also called right away).
window.PaneSettings = (() => {
  const { invoke } = window.__TAURI__.core;
  const $ = (id) => document.getElementById(id);

  const dialog = $("settings");
  const zip = $("zip");
  const zipError = $("zip-error");

  let current = { zip: "", disabledPackages: [] };
  const listeners = [];

  function apply() {
    for (const fn of listeners) fn(current);
  }

  // Changed elsewhere too (a widget package turned on or off).
  window.__TAURI__.event.listen("settings-changed", (e) => {
    current = e.payload;
    apply();
  });

  async function load() {
    try {
      current = await invoke("get_settings");
    } catch (err) {
      console.error("Could not load settings", err);
    }
    apply();
  }

  async function save(next) {
    try {
      await invoke("save_settings", { settings: next });
      current = next;
    } catch (err) {
      console.error("Could not save settings", err);
    }
    apply();
  }

  const preview = $("wallpaper-preview");
  const wallpaperName = $("wallpaper-name");
  const wallpaperError = $("wallpaper-error");
  const chooseWallpaper = $("wallpaper-choose");

  function showWallpaper() {
    const { url, path } = window.Backdrop;
    preview.style.backgroundImage = url ? `url("${url}")` : "none";
    preview.classList.toggle("blank", !url);
    // Windows keeps a converted copy called "TranscodedWallpaper"; its name means nothing.
    const name = path.split("\\").pop();
    wallpaperName.textContent = !path ? "Solid white" : /^TranscodedWallpaper/i.test(name) ? "Current wallpaper" : name;
  }

  chooseWallpaper.addEventListener("click", async () => {
    wallpaperError.hidden = true;
    chooseWallpaper.disabled = true;
    try {
      if (await invoke("pick_wallpaper")) {
        await window.Backdrop.refresh();
        showWallpaper();
      }
    } catch (err) {
      wallpaperError.textContent = String(err);
      wallpaperError.hidden = false;
    } finally {
      chooseWallpaper.disabled = false;
    }
  });

  // Windows shell (Explorer): started on demand, for Windows Settings and
  // Store apps. The backend says when it starts or stops, however that happens.
  const shellStatus = $("shell-status");
  const shellToggle = $("shell-toggle");
  let shellRunning = false;
  let shellBusy = false;

  function showShell() {
    shellStatus.textContent = shellBusy
      ? shellRunning
        ? "Stopping…"
        : "Starting…"
      : shellRunning
        ? "Running"
        : "Not running";
    shellToggle.textContent = shellRunning ? "Stop" : "Start";
    shellToggle.disabled = shellBusy;
  }

  shellToggle.addEventListener("click", async () => {
    shellBusy = true;
    showShell();
    try {
      await invoke(shellRunning ? "stop_windows_shell" : "start_windows_shell");
      shellRunning = await invoke("windows_shell_running");
    } catch (err) {
      console.error(err);
    } finally {
      shellBusy = false;
      showShell();
    }
  });

  window.__TAURI__.event.listen("windows-shell-changed", (e) => {
    shellRunning = e.payload;
    showShell();
  });

  function open() {
    invoke("windows_shell_running").then((running) => {
      shellRunning = running;
      showShell();
    });
    showWallpaper();
    wallpaperError.hidden = true;
    zip.value = current.zip;
    zipError.hidden = true;
    showSettingsView();
    loadWidgetLocks();
    dialog.showModal();
  }

  // Digits only, at most 5.
  zip.addEventListener("input", () => {
    zip.value = zip.value.replace(/\D/g, "").slice(0, 5);
    zipError.hidden = true;
  });

  zip.addEventListener("change", () => {
    const value = zip.value;
    if (value && value.length !== 5) {
      zipError.hidden = false;
      return;
    }
    if (value !== current.zip) save({ ...current, zip: value });
  });

  // ---- Widgets -------------------------------------------------------------------
  // One section each for the pane and the desktop: a Widgets button, which
  // turns the settings into a widget picker for that surface, and a switch
  // to lock its layout. The layout lives in the backend (widgets.rs), which
  // tells both windows about every change.

  const settingsView = dialog.querySelector(".settings-form:not(.widget-picker):not(.packages-view)");
  const picker = $("widget-picker");
  const packagesView = $("widget-packages");
  const pickerTitle = $("widget-picker-title");
  const pickerNote = $("widget-picker-note");
  const widgetList = $("widget-list");
  const locks = [...dialog.querySelectorAll("[data-widgets-lock]")];
  const ADDED_FOR = 1500; // ms the "Added" note shows
  const SURFACE = {
    pane: { title: "Pane widgets", note: "Pick one to add it to the pane." },
    desktop: { title: "Desktop widgets", note: "Pick one to add it to the desktop." },
  };
  let pickingFor = "pane";
  let opener = null;

  function showSettingsView() {
    picker.hidden = true;
    packagesView.hidden = true;
    settingsView.hidden = false;
  }

  function showPicker(surface) {
    pickingFor = surface;
    pickerTitle.textContent = SURFACE[surface].title;
    pickerNote.textContent = `${SURFACE[surface].note} Drag it to move it, or its corner to resize it.`;
    for (const status of widgetList.querySelectorAll(".widget-option-status")) status.textContent = "";
    settingsView.hidden = true;
    picker.hidden = false;
    widgetList.querySelector("button")?.focus();
  }

  function showLocks(layout) {
    for (const input of locks) {
      input.checked = input.dataset.widgetsLock === "pane" ? layout.paneLocked : layout.locked;
    }
  }

  async function loadWidgetLocks() {
    try {
      const layout = await invoke("get_widgets");
      placed = layout.widgets;
      showLocks(layout);
    } catch (err) {
      console.error("Could not load the widgets", err);
    }
  }

  for (const input of locks) {
    input.addEventListener("change", () => {
      invoke("lock_widgets", { surface: input.dataset.widgetsLock, locked: input.checked }).catch((err) => {
        console.error("Could not lock the widgets", err);
        input.checked = !input.checked;
      });
    });
  }

  window.__TAURI__.event.listen("widgets-changed", (e) => {
    placed = e.payload.widgets;
    showLocks(e.payload);
  });

  // A small picture of a size: one square per cell.
  function sizePicture([w, h]) {
    const pic = document.createElement("span");
    pic.className = "size-picture";
    pic.style.gridTemplateColumns = `repeat(${w}, 8px)`;
    pic.setAttribute("aria-hidden", "true");
    for (let i = 0; i < w * h; i++) pic.append(document.createElement("span"));
    return pic;
  }

  const disabled = () => current.disabledPackages ?? [];
  const packageOn = (pkg) => !pkg.optional || !disabled().includes(pkg.id);

  // The picker: the widgets of each package that's on, under its name.
  function buildPicker() {
    const items = window.Widgets.packages()
      .filter((pkg) => packageOn(pkg) && pkg.defs.length)
      .flatMap((pkg) => {
        const head = document.createElement("li");
        head.className = "widget-group";
        const label = document.createElement("h3");
        label.className = "group-label";
        label.textContent = pkg.name;
        head.append(label);
        return [head, ...pkg.defs.map(pickerItem)];
      });
    widgetList.replaceChildren(...items);
  }

  function pickerItem(def) {
    const [w, h] = def.sizes[0];
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "widget-option glass";
    const text = document.createElement("span");
    text.className = "widget-option-text";
    const name = document.createElement("span");
    name.className = "widget-option-name";
    name.textContent = def.name;
    const description = document.createElement("span");
    description.className = "widget-option-description";
    description.textContent = def.description ?? "";
    text.append(name, description);
    const status = document.createElement("span");
    status.className = "widget-option-status";
    button.append(sizePicture(def.sizes[0]), text, status);

    let timer = 0;
    button.addEventListener("click", async () => {
      try {
        await invoke("add_widget", { surface: pickingFor, kind: def.kind, w, h });
        status.textContent = "Added";
      } catch (err) {
        console.error("Could not add the widget", err);
        status.textContent = "Couldn't add";
      }
      clearTimeout(timer);
      timer = setTimeout(() => (status.textContent = ""), ADDED_FOR);
    });
    li.append(button);
    return li;
  }

  for (const button of dialog.querySelectorAll("[data-widgets-open]")) {
    button.addEventListener("click", () => {
      opener = button;
      showPicker(button.dataset.widgetsOpen);
    });
  }
  $("widgets-back").addEventListener("click", () => {
    showSettingsView();
    opener?.focus();
  });
  // ---- Widget packages -------------------------------------------------------------
  // Every package (src/widgets/list.js) with its widgets listed; the
  // optional ones (for apps, like Steam) with a switch. Turning one off
  // removes its widgets from both surfaces for good, so if there are any it
  // asks first.

  const packageList = $("package-list");
  const packagesSummary = $("packages-summary");
  const el = window.Widgets.el;
  let placed = []; // every placed widget (from the layout), to count a package's

  function showPackagesSummary() {
    const optional = window.Widgets.packages().filter((p) => p.optional);
    packagesSummary.textContent = optional.map((p) => `${p.name} ${packageOn(p) ? "on" : "off"}`).join(", ");
  }

  // Focus `target`, with the controller's ring if it's in use.
  function focusOn(target) {
    if (document.body.classList.contains("pad-mode") && window.Pad) window.Pad.setFocus(target);
    else target.focus();
  }

  function packageItem(pkg) {
    const li = el("li", "package glass");
    const head = el("div", "package-head");
    const text = el("span", "package-text");
    text.append(el("span", "package-name", pkg.name), el("span", "package-description", pkg.description ?? ""));
    head.append(text);
    li.append(head, el("p", "package-widgets", pkg.defs.map((d) => d.name).join(" · ")));
    if (!pkg.optional) {
      head.append(el("span", "package-status", "Always on"));
      return li;
    }

    const toggle = el("label", "switch");
    const input = el("input");
    input.type = "checkbox";
    input.setAttribute("role", "switch");
    input.setAttribute("aria-label", `${pkg.name} widgets`);
    input.dataset.package = pkg.id;
    input.checked = packageOn(pkg);
    toggle.append(input);
    head.append(toggle);

    // "Remove 2 Steam widgets…?" with Keep and Remove.
    const confirm = el("div", "package-confirm");
    confirm.hidden = true;
    const ask = el("span", "package-confirm-text");
    const keep = el("button", "button glass", "Keep");
    keep.type = "button";
    const remove = el("button", "button glass", "Remove");
    remove.type = "button";
    const buttons = el("div", "package-confirm-buttons");
    buttons.append(keep, remove);
    confirm.append(ask, buttons);
    li.append(confirm);

    async function set(enabled) {
      input.disabled = true;
      try {
        await invoke("set_widget_package", { package: pkg.id, enabled, kinds: pkg.widgets });
      } catch (err) {
        console.error("Could not change the widget package", err);
        input.checked = packageOn(pkg);
      } finally {
        input.disabled = false;
      }
    }

    input.addEventListener("change", () => {
      confirm.hidden = true;
      if (input.checked) return set(true);
      const count = placed.filter((p) => pkg.widgets.includes(p.kind)).length;
      if (!count) return set(false);
      // Stays on until they say so.
      input.checked = true;
      ask.textContent = `Remove ${count} ${pkg.name} widget${count === 1 ? "" : "s"} from the pane and the desktop?`;
      confirm.hidden = false;
      focusOn(keep);
    });
    keep.addEventListener("click", () => {
      confirm.hidden = true;
      focusOn(input);
    });
    remove.addEventListener("click", () => {
      confirm.hidden = true;
      input.checked = false;
      focusOn(input);
      set(false);
    });
    return li;
  }

  function buildPackages() {
    packageList.replaceChildren(...window.Widgets.packages().map(packageItem));
    showPackagesSummary();
  }

  // A package turned on or off (here or not): the switches, the summary and
  // the picker follow.
  function packagesChanged() {
    for (const input of packageList.querySelectorAll("input[data-package]")) {
      input.checked = !disabled().includes(input.dataset.package);
    }
    showPackagesSummary();
    buildPicker();
  }

  $("packages-open").addEventListener("click", (e) => {
    opener = e.currentTarget;
    for (const c of packageList.querySelectorAll(".package-confirm")) c.hidden = true;
    settingsView.hidden = true;
    packagesView.hidden = false;
    packageList.querySelector("input")?.focus();
  });
  $("packages-back").addEventListener("click", () => {
    showSettingsView();
    opener?.focus();
  });

  window.Widgets.ready.then(() => {
    buildPicker();
    buildPackages();
    listeners.push(packagesChanged);
  });

  // Clicking the dimmed area around the dialog closes it.
  dialog.addEventListener("click", (e) => {
    if (e.target === dialog) dialog.close();
  });

  load();

  return {
    open,
    // Open the settings at the widget picker for "pane" or "desktop".
    openPicker(surface) {
      open();
      opener = dialog.querySelector(`[data-widgets-open="${surface}"]`);
      showPicker(surface);
    },
    close: () => dialog.open && dialog.close(),
    isOpen: () => dialog.open,
    get: () => current,
    onChange(fn) {
      listeners.push(fn);
      fn(current);
    },
  };
})();
