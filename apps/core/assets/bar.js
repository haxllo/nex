/* The bar's page: it paints the strip and nothing else.
 *
 * The host owns the edge (SHAppBarMessage) and the palette decision. This file
 * only applies what the host pushes, as CSS custom properties, the same way the
 * panel's state is applied. Keeping the decision in Rust means the bar and the
 * panel cannot disagree about what "black" or "light" means, and the contrast
 * rule - the bar scores its own top strip, not the panel's rect - has one
 * implementation, in bar.rs, where it is already tested.
 *
 * Contract (PostWebMessageAsJson):
 *
 *   { "t": "barState", "v": {
 *       "theme": "dark" | "light",
 *       "material": "glass" | "acrylic" | "opaque",
 *       "surface": "#121212",
 *       "foreground": "#c8c8c8",
 *       "border": "rgba(255, 255, 255, 0.08)",
 *       "height": 30,
 *       "native": true } }
 *
 * `native` is whether the glass worker's pane is behind the strip right now. True
 * means drop `--bar-surface` so the refracted pixels show through; false means
 * paint it, which is the legible fallback before the pane lands and after a lost
 * device. The page does not decide this: a device that went away is not something
 * JavaScript can see, so the host tells it.
 *
 * `height` is in device-independent pixels: bar_height_px(dpi) / dpi, so CSS
 * works in DIPs and a 125% monitor gets a 30px strip, not a 37.5px one.
 *
 * Opaque wins over light/dark. The page does not enforce that rule, it obeys it:
 * an opaque black panel sends `theme: "light", material: "opaque", surface:
 * "#121212"` and the strip is black. The theme attribute is still set, because
 * the tokens around the strip - the text ramp, the focus ring - are the theme's
 * and only the surface is overridden. */

(function () {
  "use strict";

  const DEFAULT_HEIGHT_PX = 30;
  const THEMES = new Set(["dark", "light"]);
  const MATERIALS = new Set(["glass", "acrylic", "opaque"]);
  const COLOUR_VARS = {
    surface: "--bar-surface",
    foreground: "--bar-foreground",
    border: "--bar-border",
  };

  /**
   * Find one element under a root, or nothing.
   *
   * `apply()` and its parts are exported so the gate can run them in node, where the
   * root is a bare object that records what was set - no DOM, no `querySelector`. A
   * render path that assumed one made every one of those tests die on
   * `root.querySelector is not a function`, which said "the page is broken" when the
   * page was fine and the harness was. A missing querySelector means "there is
   * nothing to draw into", which is the same answer as a missing element.
   */
  function find(root, selector) {
    if (!root || typeof root.querySelector !== "function") return null;
    return root.querySelector(selector);
  }

  /** A height the page can draw a row in, rounded to whole DIPs. */
  function heightPx(value) {
    const height = Number(value);
    if (!Number.isFinite(height) || height <= 0) return DEFAULT_HEIGHT_PX;
    return Math.round(height);
  }

  /** A colour string the host meant to send, or null. */
  function colour(value) {
    if (typeof value !== "string") return null;
    const trimmed = value.trim();
    return trimmed ? trimmed : null;
  }

  /**
   * Read one message, if it is a bar state.
   *
   * Anything else is ignored. The panel and the bar are served by one WebView2
   * environment, so this page will see traffic that was not meant for it; a
   * message type it does not know is not an error and must not clear the strip.
   */
  function state(message) {
    if (!message || typeof message !== "object") return null;
    if (message.t !== "barState") return null;
    const raw = message.v;
    if (!raw || typeof raw !== "object") return null;
    return {
      theme: THEMES.has(raw.theme) ? raw.theme : null,
      material: MATERIALS.has(raw.material) ? raw.material : null,
      surface: colour(raw.surface),
      foreground: colour(raw.foreground),
      border: colour(raw.border),
      height: heightPx(raw.height),
      native: raw.native === true,
      // The backdrop's own palette, scored over the strip's rect. The config
      // theme is the *surface token*; on glass the pixels under the text are
      // the wallpaper, so these - not `theme` - decide what the text can be
      // read against.
      glassLight: typeof raw.glassLight === "boolean" ? raw.glassLight : null,
      glassInk: typeof raw.glassInk === "number" ? raw.glassInk : null,
      pins: pinList(raw.pins),
      status: statusValue(raw.status),
      menu: menuList(raw.menu),
      // The version string, or null. A strip that drew the badge for an empty string
      // would show a button with no label.
      update: typeof raw.update === "string" && raw.update.trim() ? raw.update.trim() : null,
    };
  }

  /**
   * The pins, as the host sent them.
   *
   * A pin without a path is not a target, so it is dropped rather than drawn as a
   * button that can do nothing. `icon` is absent rather than empty when the cache
   * has not decoded one yet, which the page draws as the title's first letter: a
   * pin that cannot be launched is a bug, a pin whose icon has not landed yet is
   * just an icon arriving.
   */
  function pinList(value) {
    if (!Array.isArray(value)) return [];
    const out = [];
    for (const raw of value) {
      if (!raw || typeof raw !== "object") continue;
      const path = typeof raw.path === "string" ? raw.path.trim() : "";
      if (!path) continue;
      const title = typeof raw.title === "string" ? raw.title.trim() : "";
      out.push({
        path,
        title: title || path,
        kind: typeof raw.kind === "string" ? raw.kind : "app",
        icon: typeof raw.icon === "string" && raw.icon.startsWith("data:") ? raw.icon : null,
      });
    }
    return out;
  }

  /** The machine's state, or nulls when the host sent none this build. */
  function statusValue(raw) {
    if (!raw || typeof raw !== "object") return null;
    let battery = null;
    if (raw.battery && typeof raw.battery === "object") {
      const percent = Number(raw.battery.percent);
      if (Number.isFinite(percent) && percent >= 0 && percent <= 100) {
        battery = { percent: Math.round(percent), charging: raw.battery.charging === true };
      }
    }
    // The adapter and device lists, as the host read them. A row without a name is
    // dropped rather than drawn blank: an empty line in a list reads as a bug.
    const names = [];
    if (Array.isArray(raw.networks)) {
      for (const entry of raw.networks) {
        if (!entry || typeof entry !== "object") continue;
        const name = typeof entry.name === "string" ? entry.name.trim() : "";
        if (!name) continue;
        const kind = typeof entry.kind === "string" ? entry.kind : "other";
        // The network a Wi-Fi adapter is joined to, when the host could ask. Absent
        // is "not joined", not "unknown": the row says Wi-Fi and leaves the rest out
        // rather than printing an empty word after it.
        const ssid = typeof entry.ssid === "string" ? entry.ssid.trim() : "";
        names.push({ name, kind, ssid: ssid || null });
      }
    }
    const bluetoothDevices = [];
    if (Array.isArray(raw.bluetoothDevices)) {
      for (const entry of raw.bluetoothDevices) {
        if (typeof entry !== "string") continue;
        const name = entry.trim();
        if (name) bluetoothDevices.push(name);
      }
    }
    // Radios: kind, state and the radio's own name, so a machine with two of one kind
    // still says which one the toggle is.
    const radios = [];
    if (Array.isArray(raw.radios)) {
      for (const entry of raw.radios) {
        if (!entry || typeof entry !== "object") continue;
        const kind = typeof entry.kind === "string" ? entry.kind : "";
        if (kind !== "wifi" && kind !== "bluetooth") continue;
        radios.push({
          kind,
          on: entry.on === true,
          name: typeof entry.name === "string" ? entry.name : "",
        });
      }
    }

    let brightness = null;
    const brightnessRaw = Number(raw.brightness);
    if (Number.isFinite(brightnessRaw) && brightnessRaw >= 0 && brightnessRaw <= 100) {
      brightness = Math.round(brightnessRaw);
    }

    // The mixer: one row per session, keyed by the identifier the host matches on. A
    // row without an id cannot be controlled, so it is dropped rather than drawn.
    const appVolumes = [];
    if (Array.isArray(raw.appVolumes)) {
      for (const entry of raw.appVolumes) {
        if (!entry || typeof entry !== "object") continue;
        const id = typeof entry.id === "string" ? entry.id : "";
        if (!id) continue;
        const percent = Number(entry.percent);
        appVolumes.push({
          id,
          name: typeof entry.name === "string" && entry.name ? entry.name : "App",
          percent: Number.isFinite(percent) ? Math.max(0, Math.min(100, Math.round(percent))) : 0,
          muted: entry.muted === true,
        });
      }
    }

    const outputDevices = [];
    if (Array.isArray(raw.outputDevices)) {
      for (const entry of raw.outputDevices) {
        if (!entry || typeof entry !== "object") continue;
        const id = typeof entry.id === "string" ? entry.id : "";
        const name = typeof entry.name === "string" ? entry.name.trim() : "";
        if (!id || !name) continue;
        outputDevices.push({ id, name, active: entry.active === true });
      }
    }

    const privacyRaw = raw.privacy && typeof raw.privacy === "object" ? raw.privacy : {};

    return {
      battery,
      network: raw.network === true,
      bluetooth: raw.bluetooth === true,
      networks: names,
      bluetoothDevices,
      audio: audioValue(raw.audio),
      radios,
      brightness,
      dnd: raw.dnd === true,
      privacy: {
        microphone: privacyRaw.microphone === true,
        camera: privacyRaw.camera === true,
      },
      appVolumes,
      outputDevices,
    };
  }

  /**
   * Show or hide the update button.
   *
   * The version is the label, not a tooltip: an indicator that needs hovering to say
   * what it is has not told anyone anything. Removed rather than dimmed when there is
   * nothing to install - unlike a radio, "up to date" is the state that needs no ink.
   */
  function applyUpdate(root, version) {
    const button = find(root, "#bar-update");
    if (!button) return false;
    const label = find(root, "#bar-update-label");
    if (!version) {
      button.hidden = true;
      return false;
    }
    button.hidden = false;
    button.title = `Nex ${version} is available - click to check for updates`;
    button.setAttribute("aria-label", button.title);
    if (label) label.textContent = version;
    return true;
  }

  /**
   * Paint the status icons.
   *
   * Off is not absent: a radio that is switched off is drawn dimmed rather than
   * removed, because "no Bluetooth" and "Bluetooth off" are different answers and
   * a strip that hides one of them makes the other unreadable. A machine with no
   * battery draws no battery at all - zero would be a lie.
   */
  function applyStatus(root, status) {
    if (!status) return false;

    // Privacy dots: shown only while something holds the capability, and coloured by
    // which one it is. A dot that is always there, in grey, teaches people to ignore
    // the one that matters.
    const privacy = find(root, "#bar-privacy");
    if (privacy) {
      const mic = status.privacy.microphone;
      const cam = status.privacy.camera;
      privacy.hidden = !mic && !cam;
      for (const dot of privacy.querySelectorAll("[data-dot]")) {
        const active = dot.dataset.dot === "microphone" ? mic : cam;
        dot.dataset.active = active ? "true" : "false";
        dot.hidden = !active;
      }
    }
    const network = find(root, '[data-bar-status="network"]');
    const bluetooth = find(root, '[data-bar-status="bluetooth"]');
    const battery = find(root, "#bar-battery");
    if (network) network.dataset.on = status.network ? "true" : "false";
    if (bluetooth) bluetooth.dataset.on = status.bluetooth ? "true" : "false";
    if (battery) {
      if (status.battery) {
        battery.hidden = false;
        battery.textContent = `${status.battery.percent}%`;
        battery.dataset.charging = status.battery.charging ? "true" : "false";
        battery.dataset.low = status.battery.percent <= 20 && !status.battery.charging ? "true" : "false";
      } else {
        battery.hidden = true;
      }
    }
    return true;
  }

  /** The output device's level, or null when Core Audio had no endpoint. */
  function audioValue(raw) {
    if (!raw || typeof raw !== "object") return null;
    const percent = Number(raw.percent);
    if (!Number.isFinite(percent) || percent < 0 || percent > 100) return null;
    return { percent: Math.round(percent), muted: raw.muted === true };
  }

  /** The system menu rows, as the host sent them. */
  function menuList(value) {
    if (!Array.isArray(value)) return [];
    const out = [];
    for (const raw of value) {
      if (!raw || typeof raw !== "object") continue;
      const id = typeof raw.id === "string" ? raw.id.trim() : "";
      const label = typeof raw.label === "string" ? raw.label.trim() : "";
      if (!id || !label) continue;
      out.push({
        id,
        label,
        separator: raw.separator === true,
        checked: raw.checked === true,
      });
    }
    return out;
  }

  /**
   * Draw the menu's rows once, hidden.
   *
   * Rebuilt only when the list changed: game mode's label and tick change with the
   * config, and rebuilding an open popup on every state push would close it under
   * the cursor - the one thing a menu must not do.
   */
  function applyMenu(root, list) {
    const popup = find(root, "#bar-menu-popup");
    if (!popup) return false;
    const key = JSON.stringify(list.map((row) => [row.id, row.label, row.separator, row.checked]));
    if (popup.dataset.barMenu === key) return false;
    popup.dataset.barMenu = key;
    const open = !popup.hidden;
    popup.replaceChildren();
    for (const row of list) {
      if (row.separator) {
        const rule = document.createElement("div");
        rule.className = "bar-menu-separator";
        rule.setAttribute("role", "separator");
        popup.appendChild(rule);
      }
      const item = document.createElement("button");
      item.type = "button";
      item.className = "bar-menu-item";
      item.dataset.barMenuRow = row.id;
      item.setAttribute("role", "menuitem");
      if (row.checked) item.dataset.checked = "true";
      item.textContent = row.label;
      popup.appendChild(item);
    }
    popup.hidden = !open;
    // The rows changed under an open popup - game mode's label is the one that
    // moves - so its height did too, and the window's clickable region has to
    // follow it rather than remember the old one.
    if (open && typeof window !== "undefined") {
      const rect = popup.getBoundingClientRect();
      if (rect.width && rect.height) {
        const round = Math.round;
        send(root, `menuopen|${round(rect.left)},${round(rect.top)},${round(rect.width)},${round(rect.height)}`);
      }
    }
    return true;
  }

  /**
   * Open and close the popup, and send the chosen row.
   *
   * Closing on anything else is the whole of a menu's contract: a popup that stays
   * with the cursor is a popup that swallows the next click. Escape and a click
   * anywhere outside both close it, and the rows are handled by delegation so a
   * rebuild cannot leave a row unwired.
   */
  /**
   * The popups, one open at a time.
   *
   * The system menu and the per-status panels are the same object with different
   * contents: one surface, one announce, one close rule. A strip with two popups
   * open is a strip you have to dismiss twice to get out of, and two rectangles for
   * the host to union is a window region nobody can reason about.
   */
  function startPopups(root) {
    // One Control Center, opened by any of the status buttons and by its own icon.
    // A panel per status was three popups that each answered a quarter of the
    // question, and macOS settled this shape years ago: radios and levels together.
    const panels = [];
    for (const panel of root.querySelectorAll(".bar-menu")) {
      if (panel.id) panels.push(panel);
    }
    const toggles = [];
    for (const toggle of root.querySelectorAll("[data-bar-open]")) {
      const panel = root.querySelector(toggle.dataset.barOpen);
      if (panel) toggles.push({ toggle, panel });
    }
    if (!panels.length || !toggles.length) return null;

    function openPanel() {
      return panels.find((panel) => !panel.hidden) || null;
    }

    /**
     * Tell the host where the open panel is.
     *
     * The strip's window reserves 30 px and draws a panel that hangs below it, so the
     * window is taller than what the shell reserved and the *region* decides what is
     * clickable. Only the page knows how tall the panel came out.
     */
    function announce() {
      const open = openPanel();
      if (!open) {
        send(root, "menuclosed");
        return;
      }
      const rect = open.getBoundingClientRect();
      if (!rect.width || !rect.height) return;
      const round = Math.round;
      send(root, `menuopen|${round(rect.left)},${round(rect.top)},${round(rect.width)},${round(rect.height)}`);
    }

    function close(focusToggle) {
      const open = openPanel();
      if (!open) return;
      open.hidden = true;
      for (const entry of toggles) {
        if (entry.panel === open) entry.toggle.setAttribute("aria-expanded", "false");
      }
      announce();
      if (focusToggle) {
        const entry = toggles.find((candidate) => candidate.panel === open);
        if (entry) entry.toggle.focus();
      }
    }

    function openEntry(entry) {
      for (const panel of panels) {
        if (panel !== entry.panel) panel.hidden = true;
      }
      for (const other of toggles) {
        other.toggle.setAttribute("aria-expanded", other.panel === entry.panel ? "true" : "false");
      }
      entry.panel.hidden = false;
      announce();
      const first = entry.panel.querySelector("button, input");
      if (first) first.focus();
    }

    for (const entry of toggles) {
      entry.toggle.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        if (entry.panel.hidden) {
          openEntry(entry);
        } else {
          close(false);
        }
      });
    }

    // The menu and the control centre both act by delegation, so a rebuild of either
    // cannot leave a row unwired.
    for (const panel of panels) {
      panel.addEventListener("click", (event) => {
        const radio = event.target.closest("[data-bar-radio]");
        if (radio) {
          event.preventDefault();
          event.stopPropagation();
          const kind = radio.dataset.barRadio;
          const on = radio.dataset.on === "true";
          send(root, `radio|${kind}|${on ? 0 : 1}`);
          return;
        }
        const row = event.target.closest("[data-bar-menu-row]");
        if (row) {
          event.preventDefault();
          event.stopPropagation();
          const id = row.dataset.barMenuRow;
          close(false);
          send(root, `menu|${id}`);
          return;
        }
        const action = event.target.closest("[data-bar-action]");
        if (!action) return;
        event.preventDefault();
        event.stopPropagation();
        close(false);
        send(root, action.dataset.barAction);
      });
    }

    const dnd = root.querySelector("#bar-cc-dnd");
    if (dnd) {
      dnd.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        send(root, `dnd|${dnd.dataset.on === "true" ? 0 : 1}`);
      });
    }

    // Sliders are the one control that changes the machine while being dragged. A call
    // per input event would be a system call per pixel of travel, so the value is
    // coalesced to one per pause, and the label follows the thumb because the host's
    // echo is a round trip and a label that lags reads as a slider that is broken.
    function wireSlider(id, valueId, command, isLive) {
      const slider = root.querySelector(id);
      if (!slider) return;
      let pending = null;
      let timer = null;

      function flush() {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        if (pending === null) return;
        const level = pending;
        pending = null;
        send(root, `${command}|${level}`);
      }

      slider.addEventListener("input", () => {
        const level = Math.round(Number(slider.value));
        if (!Number.isFinite(level)) return;
        pending = Math.max(0, Math.min(100, level));
        const label = root.querySelector(valueId);
        if (label) label.textContent = `${pending}%`;
        if (isLive()) {
          if (timer === null) timer = setTimeout(flush, 80);
        }
      });
      slider.addEventListener("change", flush);
      slider.addEventListener("blur", flush);
    }

    wireSlider("#bar-vol-master", "#bar-vol-master-value", "volume", () => true);
    wireSlider("#bar-cc-brightness", "#bar-cc-brightness-value", "brightness", () => true);

    // One handler for every app slider, on the container: the rows are rebuilt as
    // sessions come and go, and per-row listeners would go with them.
    const apps = root.querySelector("#bar-vol-apps");
    if (apps) {
      let pendingApp = null;
      let appTimer = null;

      function flushApp() {
        if (appTimer !== null) {
          clearTimeout(appTimer);
          appTimer = null;
        }
        if (!pendingApp) return;
        const { id, level } = pendingApp;
        pendingApp = null;
        send(root, `appvolume|${id}|${level}`);
      }

      apps.addEventListener("input", (event) => {
        const slider = event.target.closest("input[type=range]");
        if (!slider) return;
        const row = slider.closest("[data-app]");
        if (!row) return;
        const level = Math.max(0, Math.min(100, Math.round(Number(slider.value))));
        if (!Number.isFinite(level)) return;
        pendingApp = { id: row.dataset.app, level };
        if (appTimer === null) appTimer = setTimeout(flushApp, 80);
      });
      apps.addEventListener("change", flushApp);
    }

    const doc = root.ownerDocument || document;
    doc.addEventListener("click", (event) => {
      const open = openPanel();
      if (!open) return;
      for (const entry of toggles) {
        if (entry.panel !== open) continue;
        if (open.contains(event.target) || entry.toggle.contains(event.target)) return;
      }
      close(false);
    });
    doc.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      if (!openPanel()) return;
      event.preventDefault();
      close(true);
    });

    return { announce, close };
  }

  /**
   * One list of rows, rebuilt only when the rows changed.
   *
   * Rebuilding on every push would drop the hover and the scroll position of a list
   * the user is reading - the same reason the clock does not recreate its own text.
   */
  function renderList(el, rows) {
    if (!el) return;
    const key = JSON.stringify(rows);
    if (el.dataset.barRows === key) return;
    el.dataset.barRows = key;
    el.replaceChildren();
    for (const row of rows) {
      const item = document.createElement("li");
      item.className = "bar-list-item";
      const name = document.createElement("span");
      name.className = "bar-list-name";
      name.textContent = row.name;
      item.appendChild(name);
      if (row.kind) {
        const kind = document.createElement("span");
        kind.className = "bar-list-kind";
        kind.textContent = row.kind;
        item.appendChild(kind);
      }
      el.appendChild(item);
    }
  }

  /**
   * The volume panel: where the sound comes out, how loud, and who is making it.
   *
   * Sections that have nothing in them are hidden rather than left as an empty
   * heading - "Output" with no devices under it is a promise the machine did not
   * make. The app rows are rebuilt only when the *set* of apps changes, so a level
   * update (every ten seconds, and after every drag) does not yank the slider out
   * from under the cursor.
   */
  function renderVolumePanel(root, status) {
    if (!status) return false;

    const deviceList = find(root, "#bar-vol-devices");
    const outputSection = find(root, "#bar-vol-output-section");
    renderList(
      deviceList,
      // The active device is the one that matters, and it is marked in words rather
      // than by position: a list that reorders silently is a list people misread.
      status.outputDevices.map((device) => ({
        name: device.name,
        kind: device.active ? "In use" : "",
      })),
    );
    if (outputSection) outputSection.hidden = status.outputDevices.length === 0;

    const masterLabel = find(root, "#bar-vol-master-value");
    const masterSlider = find(root, "#bar-vol-master");
    if (status.audio) {
      if (masterLabel) masterLabel.textContent = `${status.audio.percent}%`;
      if (masterSlider) {
        masterSlider.disabled = false;
        if ((root.ownerDocument || document).activeElement !== masterSlider) {
          masterSlider.value = String(status.audio.percent);
        }
      }
    } else if (masterLabel) {
      masterLabel.textContent = "unavailable";
      if (masterSlider) masterSlider.disabled = true;
    }

    const appsSection = find(root, "#bar-vol-apps-section");
    const container = find(root, "#bar-vol-apps");
    if (appsSection) appsSection.hidden = status.appVolumes.length === 0;
    if (container) {
      const key = JSON.stringify(status.appVolumes.map((app) => [app.id, app.name]));
      if (container.dataset.barApps !== key) {
        container.dataset.barApps = key;
        container.replaceChildren();
        for (const app of status.appVolumes) {
          const row = document.createElement("div");
          row.className = "bar-vol-app";
          row.dataset.app = app.id;

          const label = document.createElement("span");
          label.className = "bar-vol-app-name";
          label.textContent = app.name;
          row.appendChild(label);

          const slider = document.createElement("input");
          slider.type = "range";
          slider.min = "0";
          slider.max = "100";
          slider.step = "1";
          slider.className = "bar-slider bar-vol-app-slider";
          slider.value = String(app.percent);
          slider.setAttribute("aria-label", `${app.name} volume`);
          row.appendChild(slider);

          container.appendChild(row);
        }
      }
      // Levels, without touching the DOM structure.
      for (const row of container.children) {
        const slider = row.querySelector("input");
        const app = status.appVolumes.find((entry) => entry.id === row.dataset.app);
        if (!slider || !app) continue;
        if ((root.ownerDocument || document).activeElement !== slider) {
          slider.value = String(app.percent);
        }
        row.dataset.muted = app.muted ? "true" : "false";
      }
    }
    return true;
  }

  function renderControlCenter(root, status) {
    if (!status) return false;

    // Radios: a toggle shows its own state, and pressing it asks for the opposite.
    for (const kind of ["wifi", "bluetooth"]) {
      const button = find(root, `[data-bar-radio="${kind}"]`);
      const label = find(root, `[data-radio-state="${kind}"]`);
      const radio = status.radios.find((entry) => entry.kind === kind);
      // A radio the machine does not have is dimmed rather than hidden: "no Bluetooth"
      // is information, and a row that vanishes makes the panel look half-built.
      const on = radio ? radio.on : false;
      if (button) {
        button.dataset.on = on ? "true" : "false";
        button.dataset.present = radio ? "true" : "false";
        button.title = radio ? (radio.name || kind) : `No ${kind} radio on this machine`;
      }
      if (label) label.textContent = on ? "On" : radio ? "Off" : "Not available";
    }

    const volumeLabel = find(root, "#bar-cc-volume-value");
    const volumeSlider = find(root, "#bar-cc-volume");
    if (status.audio) {
      if (volumeLabel) volumeLabel.textContent = `${status.audio.percent}%`;
      if (volumeSlider) {
        volumeSlider.disabled = false;
        if ((root.ownerDocument || document).activeElement !== volumeSlider) {
          volumeSlider.value = String(status.audio.percent);
        }
      }
    } else if (volumeLabel) {
      volumeLabel.textContent = "unavailable";
      if (volumeSlider) volumeSlider.disabled = true;
    }

    const brightnessRow = find(root, "#bar-cc-brightness-row");
    const brightnessLabel = find(root, "#bar-cc-brightness-value");
    const brightnessSlider = find(root, "#bar-cc-brightness");
    // Hidden, not disabled, when the display cannot report it: a dead slider invites a
    // drag that does nothing.
    const hasBrightness = typeof status.brightness === "number";
    if (brightnessRow) brightnessRow.hidden = !hasBrightness;
    if (brightnessSlider) {
      brightnessSlider.hidden = !hasBrightness;
      brightnessSlider.disabled = !hasBrightness;
      if (hasBrightness && (root.ownerDocument || document).activeElement !== brightnessSlider) {
        brightnessSlider.value = String(status.brightness);
      }
    }
    if (brightnessLabel && hasBrightness) brightnessLabel.textContent = `${status.brightness}%`;

    const dnd = find(root, "#bar-cc-dnd");
    if (dnd) {
      dnd.dataset.on = status.dnd ? "true" : "false";
      // Named for what the platform actually does. "Focus" would promise schedules and
      // app rules that Windows has no API for.
      dnd.textContent = status.dnd ? "Focus: on (notifications off)" : "Focus: off";
    }

    renderList(
      find(root, "#bar-cc-net-list"),
      status.networks.map((adapter) => ({
        name: adapter.name,
        kind:
          adapter.kind === "wifi"
            ? adapter.ssid || "Wi-Fi"
            : adapter.kind === "ethernet"
              ? "Ethernet"
              : "Other",
      })),
    );
    renderList(
      find(root, "#bar-cc-bt-list"),
      status.bluetoothDevices.map((name) => ({ name, kind: "" })),
    );
    const netNote = find(root, "#bar-cc-net");
    if (netNote) {
      netNote.textContent = status.network
        ? "Connected to the internet"
        : "No route to the internet";
    }
    return true;
  }

  /**
   * Draw the pins into the left region.
   *
   * Rebuilt only when the list changed: the clock ticks every second, and a strip
   * that recreates its buttons once a second would drop the hover the user is
   * aiming with. The list is compared by value for that reason.
   */
  function applyPins(root, list) {
    const region = find(root, '[data-bar-region="pins"]');
    if (!region) return false;
    const key = JSON.stringify(list.map((pin) => [pin.path, pin.title, pin.icon ? 1 : 0]));
    if (region.dataset.barPins === key) return false;
    region.dataset.barPins = key;
    region.replaceChildren();
    for (const pin of list) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "bar-pin";
      button.dataset.barAction = `launch|${pin.path}`;
      button.title = pin.title;
      button.setAttribute("aria-label", pin.title);
      if (pin.icon) {
        const img = document.createElement("img");
        img.className = "bar-pin-icon";
        img.src = pin.icon;
        img.alt = "";
        img.draggable = false;
        button.appendChild(img);
      } else {
        const letter = document.createElement("span");
        letter.className = "bar-pin-letter";
        letter.textContent = pin.title.slice(0, 1).toUpperCase();
        button.appendChild(letter);
      }
      region.appendChild(button);
    }
    // A region that was rebuilt has fresh buttons: they need the click wiring, and
    // the old ones are gone, so there is nothing to unbind.
    startActions(region);
    return true;
  }

  /** Apply a state to an element, usually document.documentElement. */
  function apply(root, next) {
    if (!root || !next) return false;
    if (next.material) root.dataset.barMaterial = next.material;
    // Always written, never left stale: a message that omits `native` means the
    // pane is not presenting, and the strip has to go back to its opaque token
    // rather than keep a transparent surface over nothing.
    root.dataset.barNative = next.native ? "true" : "false";
    // The material picks the palette, not the config theme. On glass the text
    // sits on refracted wallpaper, so a mostly-bright strip needs dark text
    // (`--text` on a light theme) and a mostly-dark one light text. Painting
    // `--bar-foreground` from the config token here is what left light grey
    // text on a pale backdrop at 1.4:1 - the CIQ-322 failure, on the bar.
    const lit = next.native && next.glassLight !== null ? next.glassLight : null;
    if (lit !== null) {
      root.dataset.theme = lit ? "light" : "dark";
      root.style.removeProperty(COLOUR_VARS.foreground);
    } else if (next.theme) {
      root.dataset.theme = next.theme;
    }
    if (lit !== null && next.glassInk !== null) {
      root.style.setProperty("--glass-ink", `${next.glassInk}%`);
    }
    for (const key of Object.keys(COLOUR_VARS)) {
      if (key === "foreground" && lit !== null) continue;
      if (next[key]) root.style.setProperty(COLOUR_VARS[key], next[key]);
    }
    root.style.setProperty("--bar-height", `${next.height}px`);
    applyPins(root, next.pins);
    applyStatus(root, next.status);
    renderControlCenter(root, next.status);
    renderVolumePanel(root, next.status);
    applyMenu(root, next.menu);
    applyUpdate(root, next.update);
    return true;
  }

  /** Parse and apply in one step; false when the message was not a bar state. */
  function receive(root, message) {
    const next = state(message);
    if (!next) return false;
    return apply(root, next);
  }

  /** Tell the host what the page applied, so a flat strip can be traced. */
  function report(root) {
    if (typeof window === "undefined") return;
    if (!window.chrome || !window.chrome.webview) return;
    try {
      window.chrome.webview.postMessage({
        t: "barApplied",
        native: root.dataset.barNative,
        material: root.dataset.barMaterial,
      });
    } catch (_) {}
  }

  /**
   * The clock, formatted in the user's own locale and 12/24-hour habit.
   *
   * `Intl.DateTimeFormat` with only hour and minute is the whole rule: it reads
   * the system's short-time pattern, so a 24-hour locale gets "14:05" and a
   * 12-hour one "2:05 PM" without this file deciding. The timer is re-armed at the
   * next whole second rather than every 1000 ms from now, so the minute cannot
   * drift a second later each hour, and it stops while the document is hidden -
   * a strip nobody can see must not keep waking the page.
   */
  function startClock(root) {
    const el = root.querySelector("#bar-clock");
    if (!el) return null;
    const format = new Intl.DateTimeFormat(undefined, {
      hour: "numeric",
      minute: "2-digit",
    });
    let timer = null;

    function tick() {
      const at = new Date();
      el.textContent = format.format(at);
      el.setAttribute("datetime", at.toISOString());
      const delay = 1000 - (at.getTime() % 1000);
      timer = setTimeout(tick, delay + 8);
    }

    function stop() {
      if (timer !== null) clearTimeout(timer);
      timer = null;
    }

    tick();
    // No `visibilitychange` gate. It used to stop the timer while the document was
    // hidden, which is right for a page nobody can see - but a strip is a window the
    // browser can decide is occluded while it is perfectly visible on screen, and the
    // transition back is not guaranteed to arrive. The clock then froze at the minute
    // it went quiet and stayed there, which reads as "the bar went to sleep".
    //
    // One `setTimeout` a second is nothing next to the frame the strip already
    // renders, and a clock that keeps time is the whole point of a clock.
    return { stop };
  }

  /**
   * Send one action to the host.
   *
   * The page never decides what an action means - the host maps it to a runtime
   * event - so this is a request, not a command: an unknown action is refused on
   * the other side rather than guessed at here.
   */
  function send(root, action) {
    if (typeof window === "undefined") return false;
    if (!window.chrome || !window.chrome.webview) return false;
    // Leave it where the host reads it. Neither transport that was supposed to
    // carry this works: `chrome.webview.postMessage` never reaches the handler,
    // and a `fetch` to the custom scheme never reaches the host. `evaluate_script`
    // does cross - the palette read-back proves it - so the command is a value the
    // host collects and the page does not clear (the host clears it as it takes
    // it, so one click cannot fire twice).
    try {
      window.__NEX_BAR_CMD__ = String(action || "");
      // Beacon: the window title is readable from outside the process, so a click
      // that never reached the page can be told apart from one the host never read.
      document.title = `NexBar cmd=${window.__NEX_BAR_CMD__}`;
      return true;
    } catch (_) {
      return false;
    }
  }

  /** Wire every `data-bar-action` element to its action. */
  function startActions(root) {
    for (const el of root.querySelectorAll("[data-bar-action]")) {
      el.addEventListener("click", (event) => {
        event.preventDefault();
        send(root, el.dataset.barAction);
      });
    }
  }

  const api = {
    state,
    apply,
    receive,
    heightPx,
    startClock,
    send,
    startActions,
    find,
    pinList,
    applyPins,
    statusValue,
    applyStatus,
    menuList,
    applyMenu,
    applyUpdate,
    startPopups,
    renderControlCenter,
    renderVolumePanel,
  };

  if (typeof globalThis !== "undefined") globalThis.NexBar = api;

  if (typeof document !== "undefined") {
    // The host seeds the first paint through an initialization script, which runs
    // before this file: the strip must be the right colour in the frame the window
    // is revealed, not one message later.
    apply(document.documentElement, state(window.__NEX_BAR_STATE__
      ? { t: "barState", v: window.__NEX_BAR_STATE__ }
      : null));
    report(document.documentElement);
    // Contents start with the first paint, not one message later: the strip is
    // revealed on a presented frame and must already read as a bar.
    startClock(document);
    startActions(document);
    startPopups(document);
    // Diagnostic: one unknown action at init, so the host's handler either logs it
    // (the bridge works) or stays silent (it does not) without needing a click.
    // Diagnostic: the window title is the one channel the host reads without IPC,
    // so it says whether the page runs and whether the bridge exists at all.
    try {
      const bridge = window.chrome && window.chrome.webview ? "ipc" : "noipc";
      document.title = "NexBar " + bridge + " acts=" + document.querySelectorAll("[data-bar-action]").length +
        " pins=" + document.querySelectorAll(".bar-pin").length +
        " bat=" + (document.querySelector("#bar-battery").hidden ? "none"
          : document.querySelector("#bar-battery").textContent) +
        " menu=" + document.querySelectorAll("#bar-menu-popup .bar-menu-item").length +
        " upd=" + (document.querySelector("#bar-update").hidden ? "none"
          : document.querySelector("#bar-update-label").textContent);
    } catch (_) {}
  }

  if (typeof window !== "undefined" && window.chrome && window.chrome.webview) {
    window.chrome.webview.addEventListener("message", (event) => {
      try {
        if (receive(document.documentElement, event.data)) {
          report(document.documentElement);
        }
      } catch (_) {}
    });
  }
})();
