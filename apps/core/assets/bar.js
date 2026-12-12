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
 * and only the surface is overridden.
 *
 * Two values travel back to the host, in separate slots: `__NEX_BAR_CMD__` is
 * the last action, `__NEX_BAR_POPUP__` is the popup rectangle (or "menuclosed").
 * They were one slot, and closing a menu before running its row meant the close
 * overwrote the row - or the row overwrote the close and left the window's
 * clickable region over an app that no longer had a popup in front of it. */

(function () {
  "use strict";

  const DEFAULT_HEIGHT_PX = 30;
  // The window's popup room at 100%: the same 300 the host used before it grew
  // to 420. Only the fallback - the host sends the live number.
  const DEFAULT_MENU_ROOM_PX = 300;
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

  /** Room below the strip for a popup, rounded to whole DIPs. */
  function roomPx(value) {
    const room = Number(value);
    if (!Number.isFinite(room) || room <= 0) return DEFAULT_MENU_ROOM_PX;
    return Math.round(room);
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
      popupTheme: THEMES.has(raw.popupTheme) ? raw.popupTheme : null,
      popupGlassKey: raw.material === "glass" && raw.native === true &&
        Array.isArray(raw.popupGlassRect) && raw.popupGlassRect.length === 4 &&
        raw.popupGlassRect.every(n => Number.isInteger(n) && n >= 0 && n <= 16384 * 64) &&
        raw.popupGlassRect[2] > 0 && raw.popupGlassRect[3] > 0 ? raw.popupGlassRect.join(",") : "",
      popupAcrylic: raw.popupAcrylic === true && raw.material === "acrylic",
      material: MATERIALS.has(raw.material) ? raw.material : null,
      surface: colour(raw.surface),
      foreground: colour(raw.foreground),
      border: colour(raw.border),
      height: heightPx(raw.height),
      menuRoom: roomPx(raw.menuRoom),
      native: raw.native === true,
      // The backdrop's own palette, scored over the strip's rect. The config
      // theme is the *surface token*; on glass the pixels under the text are
      // the wallpaper, so these - not `theme` - decide what the text can be
      // read against.
      glassLight: typeof raw.glassLight === "boolean" ? raw.glassLight : null,
      glassInk: typeof raw.glassInk === "number" ? raw.glassInk : null,
      status: statusValue(raw.status),
      menu: menuList(raw.menu),
      // The version string, or null. A strip that drew the badge for an empty string
      // would show a button with no label.
      update: typeof raw.update === "string" && raw.update.trim() ? raw.update.trim() : null,
      dockAutoHide: raw.dockAutoHide === true,
    };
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
        names.push({ name, kind, ssid: ssid || null, connected: entry.connected === true });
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
    const brightnessRaw = raw.brightness;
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

    const outputDevices = deviceList(raw.outputDevices);
    const inputDevices = deviceList(raw.inputDevices);

    // Toasts: the shell's id is what dismissing one takes, so a row without a
    // usable id is dropped rather than drawn as a dead card.
    const notifications = [];
    if (Array.isArray(raw.notifications)) {
      for (const entry of raw.notifications) {
        if (!entry || typeof entry !== "object") continue;
        const id = Number(entry.id);
        if (!Number.isFinite(id) || id < 0) continue;
        notifications.push({
          id: Math.round(id),
          app: typeof entry.app === "string" ? entry.app : "",
          title: typeof entry.title === "string" ? entry.title : "",
          body: typeof entry.body === "string" ? entry.body : "",
          created: Number.isFinite(Number(entry.created)) ? Number(entry.created) : 0,
        });
      }
    }
    // null while the host is still asking Windows, so the panel can stay quiet
    // instead of claiming a refusal it has not received.
    const notificationsAvailable =
      raw.notificationsAvailable === true
        ? true
        : raw.notificationsAvailable === false
          ? false
          : null;

    const privacyRaw = raw.privacy && typeof raw.privacy === "object" ? raw.privacy : {};

    // Which glyph the strip's network button shows. A connected Ethernet wins:
    // it is the link the machine is actually routing over, and a Wi-Fi arc on a
    // wired desktop is the wrong icon for the whole session.
    const link = names.some((entry) => entry.kind === "ethernet" && entry.connected)
      ? "ethernet"
      : names.some((entry) => entry.kind === "wifi" && entry.connected)
        ? "wifi"
        : "none";

    return {
      battery,
      network: raw.network === true,
      link,
      bluetooth: raw.bluetooth === true,
      networks: names,
      bluetoothDevices,
      audio: audioValue(raw.audio),
      microphone: audioValue(raw.microphone),
      radios,
      brightness,
      dnd: raw.dnd === true,
      privacy: {
        microphone: privacyRaw.microphone === true,
        camera: privacyRaw.camera === true,
      },
      appVolumes,
      outputDevices,
      inputDevices,
      notifications,
      notificationsAvailable,
    };
  }

  /**
   * One endpoint list, as the host sent it.
   *
   * A row without an id cannot be selected and a row without a name cannot be
   * read, so either one missing drops the row rather than drawing a button that
   * does nothing or a blank line.
   */
  function deviceList(value) {
    const out = [];
    if (!Array.isArray(value)) return out;
    for (const entry of value) {
      if (!entry || typeof entry !== "object") continue;
      const id = typeof entry.id === "string" ? entry.id : "";
      const name = typeof entry.name === "string" ? entry.name.trim() : "";
      if (!id || !name) continue;
      out.push({ id, name, active: entry.active === true });
    }
    return out;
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

  /** The dock's auto-hide switch, as the host last saved it. */
  function applyDockAutoHide(root, on) {
    const button = find(root, "#bar-dock-autohide");
    if (!button) return false;
    button.dataset.on = String(on);
    button.setAttribute("aria-pressed", String(on));
    const label = find(root, "#bar-dock-autohide-state");
    if (label) label.textContent = on ? "On" : "Off";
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
    const sound = find(root, '[data-bar-status="sound"]');
    const battery = find(root, "#bar-battery");
    if (network) {
      network.dataset.on = status.network ? "true" : "false";
      network.dataset.link = status.link;
      network.title = status.network ? "Network: connected" : "Network: offline";
    }
    if (bluetooth) {
      bluetooth.dataset.on = status.bluetooth ? "true" : "false";
      bluetooth.title = status.bluetooth ? "Bluetooth: on" : "Bluetooth: off";
    }
    if (sound) {
      // A muted endpoint is still an endpoint: the slash says "off", the level
      // stays in the panel. No audio at all dims it like a missing radio - but
      // it is not muted, so it gets no slash.
      const muted = status.audio ? status.audio.muted : false;
      sound.dataset.on = status.audio && !muted ? "true" : "false";
      sound.dataset.muted = muted ? "true" : "false";
      sound.title = status.audio
        ? muted
          ? "Sound: muted"
          : `Sound: ${status.audio.percent}%`
        : "Sound: unavailable";
      sound.setAttribute("aria-label", sound.title);
    }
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
    const rows = popup.querySelector("#bar-menu-rows");
    if (!rows) return false;
    const focused = rows.ownerDocument.activeElement;
    const restoreId = open && rows.contains(focused) ? focused.dataset.barMenuRow : null;
    const fragment = rows.ownerDocument.createDocumentFragment();
    let restore = null;
    for (const row of list) {
      if (row.separator) {
        const rule = document.createElement("div");
        rule.className = "bar-menu-separator";
        rule.setAttribute("role", "separator");
        fragment.appendChild(rule);
      }
      const item = document.createElement("button");
      item.type = "button";
      item.className = "bar-menu-item";
      item.dataset.barMenuRow = row.id;
      if (row.id === "game-mode") {
        item.setAttribute("role", "menuitemcheckbox");
        item.setAttribute("aria-checked", String(row.checked));
      } else item.setAttribute("role", "menuitem");
      item.tabIndex = -1;
      if (row.id === restoreId) restore = item;
      if (row.checked) item.dataset.checked = "true";
      item.textContent = row.label;
      fragment.appendChild(item);
    }
    rows.replaceChildren(fragment);
    if (restoreId) (restore || rows.querySelector("button"))?.focus({ preventScroll: true });
    popup.hidden = !open;
    // The rows changed under an open popup - game mode's label is the one that
    // moves - so its height did too, and the window's clickable region has to
    // follow it rather than remember the old one.
    if (open) {
      const rect = popup.getBoundingClientRect();
      if (rect.width && rect.height) parkPopup(popupCommand(rect));
    }
    return true;
  }

  /** Measured in 1/64 CSS px: keep fractional layout until the host snaps each edge at its DPI. */
  function popupCommand(rect) {
    return "menulayout|" + popupBoundsKey(rect);
  }

  function popupBoundsKey(rect) {
    return [rect.left, rect.top, rect.width, rect.height].map(n => Math.round(n * 64)).join(",");
  }

  function applyPopupGlass(root, receipt) {
    if (typeof root.querySelectorAll !== "function") return;
    for (const panel of root.querySelectorAll(".bar-menu")) {
      if (receipt && !panel.hidden && receipt === popupBoundsKey(panel.getBoundingClientRect())) {
        panel.dataset.popupGlass = receipt;
      } else {
        delete panel.dataset.popupGlass;
      }
    }
  }

  /**
   * Leave the popup's rectangle for the host, in its own slot.
   *
   * Separate from `send` on purpose: a click that closes a menu and then runs its
   * row produces both in one task, and one slot would keep only the last - either
   * losing the row, or leaving the window's region expanded over an app with no
   * popup in front of it.
   */
  function parkPopup(value) {
    if (typeof window === "undefined") return false;
    try {
      window.__NEX_BAR_POPUP__ = String(value || "");
      return true;
    } catch (_) {
      return false;
    }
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
  function nativePopupRouter(toggles, openEntry, close) {
    const ids = ["bar-menu", "bar-network", "bar-bluetooth", "bar-sound", "bar-cc", "bar-clock-button"];
    const routes = new Map(toggles.filter(({ toggle }) => ids.includes(toggle.id))
      .map((entry) => [entry.toggle.id, entry]));
    // Partial markup is not a working popup presenter. Leave the old strip up.
    if (routes.size !== ids.length) return undefined;
    return (id, anchor) => {
      const entry = routes.get(id);
      if (!entry) return false;
      if (entry.panel.hidden) openEntry(entry, anchor);
      else close(false);
      return true;
    };
  }

  function menuFocusIndex(key, current, count) {
    if (count < 1) return -1;
    if (key === "Home") return 0;
    if (key === "End") return count - 1;
    if (key === "ArrowDown") return current < 0 ? 0 : (current + 1) % count;
    if (key === "ArrowUp") return current <= 0 ? count - 1 : current - 1;
    return -1;
  }

  // GPUI sends the painted leading/trailing edge in ten-thousandths of the
  // strip width, not physical screen pixels or the cursor. This remains correct
  // on a non-primary monitor and if the two presenters have different scaling.
  function popupLeft(anchor, panelWidth, viewportWidth) {
    if (!anchor || !Number.isInteger(anchor.edge) || anchor.edge < 0 || anchor.edge > 10000 ||
        typeof anchor.start !== "boolean" || !(panelWidth > 0) || !(viewportWidth > 0)) return null;
    const edge = viewportWidth * anchor.edge / 10000;
    const inset = Math.min(8, Math.max(0, (viewportWidth - panelWidth) / 2));
    return Math.round(Math.max(inset, Math.min(edge - (anchor.start ? 0 : panelWidth),
      viewportWidth - panelWidth - inset)));
  }

  function startPopups(root) {
    // One host-owned popup region; every route shares the same lifecycle.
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

    let nativeAnchor = null;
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
        parkPopup("menuclosed");
        return;
      }
      if (nativeAnchor) {
        const left = popupLeft(nativeAnchor, open.offsetWidth, root.documentElement.clientWidth);
        if (left !== null) {
          open.style.left = left + "px";
          open.style.right = "auto";
        }
      }
      const rect = open.getBoundingClientRect();
      if (!rect.width || !rect.height) return;
      if (open.dataset.popupGlass !== popupBoundsKey(rect)) delete open.dataset.popupGlass;
      parkPopup(popupCommand(rect));
    }

    function close(focusToggle) {
      const open = openPanel();
      if (!open) return;
      delete open.dataset.popupGlass;
      open.hidden = true;
      nativeAnchor = null;
      open.style.removeProperty("left");
      open.style.removeProperty("right");
      for (const entry of toggles) {
        if (entry.panel === open) entry.toggle.setAttribute("aria-expanded", "false");
      }
      announce();
      if (focusToggle) {
        const entry = toggles.find((candidate) => candidate.panel === open);
        if (entry) entry.toggle.focus();
      }
    }

    function openEntry(entry, focus = true, anchor = null) {
      nativeAnchor = anchor;
      for (const panel of panels) {
        delete panel.dataset.popupGlass;
        if (panel !== entry.panel) panel.hidden = true;
        panel.style.removeProperty("left");
        panel.style.removeProperty("right");
      }
      for (const other of toggles) {
        other.toggle.setAttribute("aria-expanded", other.panel === entry.panel ? "true" : "false");
      }
      entry.panel.hidden = false;
      // Focus without letting the browser scroll to the control, and start the
      // panel at its top: a popup that reopened where it was scrolled to is not
      // the same panel the user asked for.
      entry.panel.scrollTop = 0;
      const first = Array.from(entry.panel.querySelectorAll("button:enabled, input:enabled"))
        .find(control => control.getClientRects().length);
      if (first && focus) first.focus({ preventScroll: true });
      announce();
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

    const dockAutoHide = root.querySelector("#bar-dock-autohide");
    if (dockAutoHide) {
      dockAutoHide.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        const on = dockAutoHide.dataset.on === "true";
        // Flip now; the host pushes the saved value back.
        dockAutoHide.dataset.on = String(!on);
        dockAutoHide.setAttribute("aria-pressed", String(!on));
        const label = root.querySelector("#bar-dock-autohide-state");
        if (label) label.textContent = on ? "Off" : "On";
        send(root, `dockautohide|${on ? 0 : 1}`);
      });
    }

    const dnd = root.querySelector("#bar-notif-focus");
    if (dnd) {
      dnd.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        send(root, `dnd|${dnd.dataset.on === "true" ? 0 : 1}`);
      });
    }

    const mute = root.querySelector("#bar-vol-mute");
    if (mute) {
      mute.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        const on = mute.dataset.on === "true";
        // Flip now: the endpoint is the worker's to change, and waiting for its
        // echo made the button look dead for a round trip.
        mute.dataset.on = on ? "false" : "true";
        mute.setAttribute("aria-pressed", on ? "false" : "true");
        mute.title = on ? "Mute" : "Unmute";
        mute.setAttribute("aria-label", mute.title);
        const sound = root.querySelector('[data-bar-status="sound"]');
        if (sound) sound.dataset.muted = on ? "false" : "true";
        send(root, `mute|${on ? 0 : 1}`);
      });
    }

    const micMute = root.querySelector("#bar-vol-mic-mute");
    if (micMute) {
      micMute.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        const on = micMute.dataset.on === "true";
        micMute.dataset.on = on ? "false" : "true";
        micMute.setAttribute("aria-pressed", on ? "false" : "true");
        micMute.title = on ? "Mute microphone" : "Unmute microphone";
        micMute.setAttribute("aria-label", micMute.title);
        send(root, `micmute|${on ? 0 : 1}`);
      });
    }

    // Endpoint rows are rebuilt as devices come and go; delegation keeps the
    // handler on the list rather than on rows that no longer exist.
    for (const list of root.querySelectorAll(".bar-device-list")) {
      list.addEventListener("click", (event) => {
        const row = event.target.closest("[data-device-id]");
        if (!row) return;
        event.preventDefault();
        event.stopPropagation();
        // Optimistic: move the mark now, let the next host push be the truth.
        for (const other of list.querySelectorAll("[data-active]")) {
          other.dataset.active = "false";
          other.setAttribute("aria-pressed", "false");
        }
        row.dataset.active = "true";
        row.setAttribute("aria-pressed", "true");
        send(root, `setdevice|${row.dataset.deviceId}`);
      });
    }

    // Rows are rebuilt as the shell's toast list changes, so dismissal is
    // delegated from the list. The row goes at once and the next push is the
    // truth if the shell refused.
    const notifList = root.querySelector("#bar-notif-list");
    if (notifList) {
      notifList.addEventListener("click", (event) => {
        const button = event.target.closest("[data-dismiss]");
        if (!button) return;
        event.preventDefault();
        event.stopPropagation();
        const row = button.closest("[data-notif]");
        if (row) row.remove();
        send(root, `dismiss|${button.dataset.dismiss}`);
        const clear = root.querySelector("#bar-clear-notifications");
        if (clear && !notifList.children.length) clear.hidden = true;
      });
    }
    const clearNotifications = root.querySelector("#bar-clear-notifications");
    if (clearNotifications) {
      clearNotifications.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        const list = root.querySelector("#bar-notif-list");
        if (list) list.replaceChildren();
        clearNotifications.hidden = true;
        send(root, "clear-notifications");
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
    wireSlider("#bar-vol-mic", "#bar-vol-mic-value", "micvolume", () => true);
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
        // The percentage is the page's while the hand is on the slider; the
        // host's echo arrives a push later and must not pull it backwards.
        const label = row.querySelector(".bar-vol-app-level");
        if (label) label.textContent = `${level}%`;
        pendingApp = { id: row.dataset.app, level };
        if (appTimer === null) appTimer = setTimeout(flushApp, 80);
      });
      apps.addEventListener("change", flushApp);
    }

    // A popup changes height as data arrives: an app joins the mixer, an adapter
    // list fills, brightness becomes available. The window's clickable region is
    // the rectangle announced when it opened, so a grown popup would have rows
    // outside the region and a shrunk one would keep dead clicks over the app
    // beneath. Watching the panel catches both without a push from the host.
    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(() => {
        if (openPanel()) announce();
      });
      for (const panel of panels) observer.observe(panel);
    }
    if (typeof window !== "undefined") {
      window.addEventListener("resize", () => {
        if (openPanel()) announce();
      });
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
      const panel = openPanel();
      if (!panel) return;
      if (event.key !== "Escape") {
        // Never consume slider arrows or move desktop focus for a native mouse open.
        if (panel.getAttribute("role") !== "menu" || !panel.contains(event.target)
            || event.ctrlKey || event.metaKey || event.altKey) return;
        const items = Array.from(panel.querySelectorAll("[data-bar-menu-row]:enabled"));
        const index = menuFocusIndex(event.key, items.indexOf(event.target), items.length);
        if (index < 0) return;
        event.preventDefault();
        items[index].focus();
        return;
      }
      event.preventDefault();
      close(true);
    });

    if (typeof window !== "undefined") {
      // A click outside the bar never reaches this page: the window does not
      // activate, so there is no focus loss to close the popup on. The host
      // watches for that click and calls this, which is the same close path
      // Escape takes.
      window.__NEX_BAR_CLOSE_POPUP__ = () => close(false);
      // Only these six strip buttons may invoke the retained popup presenter.
      // No arbitrary selector, page click or system action crosses this boundary.
      // A native mouse click must not move desktop focus into a WebView child.
      window.__NEX_BAR_TOGGLE_POPUP__ = nativePopupRouter(toggles, (entry, anchor) => openEntry(entry, false, anchor), close);

    }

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
      if (row.tone) item.dataset.tone = row.tone;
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
      if (row.action) {
        // Delegated from the panel: the list is rebuilt, the handler is not.
        const action = document.createElement("button");
        action.type = "button";
        action.className = "bar-list-action";
        action.dataset.barAction = row.action;
        action.textContent = "Set up";
        item.appendChild(action);
      }
      el.appendChild(item);
    }
  }

  /**
   * The endpoint lists: one selectable row per device.
   *
   * Rebuilt only when the set changes, like every other list here. The active
   * mark is the row's own attribute, so a click moves it before the host's next
   * push without rebuilding the list under the cursor.
   */
  function renderDeviceList(el, devices, flow) {
    if (!el) return false;
    const key = JSON.stringify(devices.map((device) => [device.id, device.name, device.active]));
    if (el.dataset.barDevices === key) return false;
    el.dataset.barDevices = key;
    el.replaceChildren();
    for (const device of devices) {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "bar-device-row";
      row.dataset.deviceId = device.id;
      row.dataset.deviceFlow = flow;
      row.dataset.active = String(device.active);
      row.setAttribute("aria-pressed", String(device.active));
      row.title = device.name;
      const name = document.createElement("span");
      name.className = "bar-device-name";
      name.textContent = device.name;
      row.appendChild(name);
      el.appendChild(row);
    }
    return true;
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

    renderDeviceList(find(root, "#bar-vol-outputs"), status.outputDevices, "output");
    renderDeviceList(find(root, "#bar-vol-inputs"), status.inputDevices, "input");

    const active = (root.ownerDocument || document).activeElement;
    const masterLabel = find(root, "#bar-vol-master-value");
    const masterSlider = find(root, "#bar-vol-master");
    if (status.audio) {
      // While the slider is focused the page's own value is the truthful one:
      // the host's echo can lag the endpoint by a push, and writing it back over
      // the hand reads as a slider that stutters.
      if (masterLabel && active !== masterSlider) {
        masterLabel.textContent = `${status.audio.percent}%`;
      }
      if (masterSlider) {
        masterSlider.disabled = false;
        if (active !== masterSlider) {
          masterSlider.value = String(status.audio.percent);
        }
      }
    } else {
      if (masterLabel) masterLabel.textContent = "unavailable";
      if (masterSlider) masterSlider.disabled = true;
    }

    const mute = find(root, "#bar-vol-mute");
    if (mute) {
      const muted = status.audio ? status.audio.muted : false;
      mute.dataset.on = muted ? "true" : "false";
      mute.disabled = !status.audio;
      mute.setAttribute("aria-pressed", muted ? "true" : "false");
      mute.title = status.audio ? (muted ? "Unmute" : "Mute") : "No audio endpoint";
      mute.setAttribute("aria-label", mute.title);
    }

    const micLabel = find(root, "#bar-vol-mic-value");
    const micSlider = find(root, "#bar-vol-mic");
    if (status.microphone) {
      if (micLabel && active !== micSlider) micLabel.textContent = `${status.microphone.percent}%`;
      if (micSlider) {
        micSlider.disabled = false;
        if (active !== micSlider) micSlider.value = String(status.microphone.percent);
      }
    } else {
      if (micLabel) micLabel.textContent = "unavailable";
      if (micSlider) micSlider.disabled = true;
    }
    const micMute = find(root, "#bar-vol-mic-mute");
    if (micMute) {
      const muted = status.microphone ? status.microphone.muted : false;
      micMute.dataset.on = muted ? "true" : "false";
      micMute.disabled = !status.microphone;
      micMute.setAttribute("aria-pressed", muted ? "true" : "false");
      micMute.title = status.microphone
        ? muted
          ? "Unmute microphone"
          : "Mute microphone"
        : "No microphone";
      micMute.setAttribute("aria-label", micMute.title);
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

          const head = document.createElement("div");
          head.className = "bar-vol-app-head";
          const label = document.createElement("span");
          label.className = "bar-vol-app-name";
          label.textContent = app.name;
          const level = document.createElement("span");
          level.className = "bar-vol-app-level";
          level.textContent = app.muted ? "Muted" : `${app.percent}%`;
          head.append(label, level);
          row.appendChild(head);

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
        row.dataset.muted = app.muted ? "true" : "false";
        if ((root.ownerDocument || document).activeElement === slider) continue;
        slider.value = String(app.percent);
        const level = row.querySelector(".bar-vol-app-level");
        if (level) level.textContent = app.muted ? "Muted" : `${app.percent}%`;
      }
    }
    return true;
  }

  /**
   * The notification list under the calendar.
   *
   * Rebuilt only when the rows change. A refusal from Windows is a sentence, not
   * an empty list: an empty panel reads as "nothing happened", which is a
   * different answer from "Nex was not allowed to look".
   */
  function renderNotifications(root, status) {
    if (!status) return false;
    const list = find(root, "#bar-notif-list");
    const note = find(root, "#bar-notif-note");
    const clear = find(root, "#bar-clear-notifications");
    const available = status.notificationsAvailable;
    const rows = status.notifications;

    if (note) {
      note.textContent =
        available === false
          ? "Windows did not give Nex access to notifications. Open notification settings to allow it."
          : available === null
            ? "Checking notification access..."
            : rows.length
              ? ""
              : "No notifications";
      note.hidden = !note.textContent;
      // The dot is for the refusal (amber); an empty list is not a warning.
      if (available === false) note.dataset.on = "false";
      else delete note.dataset.on;
    }
    if (clear) clear.hidden = !available || rows.length === 0;
    if (!list) return false;

    const key = JSON.stringify(
      rows.map((row) => [row.id, row.app, row.title, row.body, row.created]),
    );
    if (list.dataset.barNotif === key) return false;
    list.dataset.barNotif = key;
    list.replaceChildren();
    for (const row of rows) {
      const item = document.createElement("li");
      item.className = "bar-notif";
      item.dataset.notif = String(row.id);

      const head = document.createElement("div");
      head.className = "bar-notif-meta";
      const app = document.createElement("span");
      app.className = "bar-notif-app";
      app.textContent = row.app || "Windows";
      const time = document.createElement("span");
      time.className = "bar-notif-time";
      time.textContent = notificationTime(row.created);
      head.append(app, time);
      item.appendChild(head);

      if (row.title) {
        const title = document.createElement("p");
        title.className = "bar-notif-title";
        title.textContent = row.title;
        item.appendChild(title);
      }
      if (row.body) {
        const body = document.createElement("p");
        body.className = "bar-notif-body";
        body.textContent = row.body;
        item.appendChild(body);
      }

      const dismiss = document.createElement("button");
      dismiss.type = "button";
      dismiss.className = "bar-notif-dismiss";
      dismiss.dataset.dismiss = String(row.id);
      dismiss.title = "Dismiss";
      dismiss.setAttribute("aria-label", "Dismiss notification");
      dismiss.textContent = "\u00d7";
      item.appendChild(dismiss);

      list.appendChild(item);
    }
    return true;
  }

  /** A toast's time: the clock for today, the date before that. */
  function notificationTime(seconds) {
    if (!seconds) return "";
    const at = new Date(seconds * 1000);
    if (Number.isNaN(at.getTime())) return "";
    const now = new Date();
    const sameDay =
      at.getFullYear() === now.getFullYear() &&
      at.getMonth() === now.getMonth() &&
      at.getDate() === now.getDate();
    return sameDay
      ? new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" }).format(at)
      : new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" }).format(at);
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
        // A radio this machine does not have is a dead control, not a dim one:
        // pressing it asked the worker to switch hardware that is not there.
        button.disabled = !radio;
        button.setAttribute("aria-pressed", String(on));
        button.title = radio ? (radio.name || kind) : `No ${kind} radio on this machine`;
      }
      if (label) label.textContent = on ? "On" : radio ? "Off" : "Not available";
    }

    const netState = find(root, "#bar-net-state");
    if (netState) {
      const local = status.networks.some((adapter) => adapter.connected);
      netState.textContent = status.network ? "Online" : local ? "Local" : "Offline";
      netState.dataset.state = status.network ? "on" : local ? "local" : "off";
    }
    const btState = find(root, "#bar-bt-state");
    if (btState) {
      const btRadio = status.radios.find((entry) => entry.kind === "bluetooth");
      btState.textContent = !btRadio ? "Not available" : btRadio.on ? "On" : "Off";
      btState.dataset.state = !btRadio ? "na" : btRadio.on ? "on" : "off";
    }

    const brightnessRow = find(root, "#bar-cc-brightness-row");
    const brightnessLabel = find(root, "#bar-cc-brightness-value");
    const brightnessSlider = find(root, "#bar-cc-brightness");
    // Hidden, not disabled, when the display cannot report it: a dead slider invites a
    // drag that does nothing.
    const hasBrightness = typeof status.brightness === "number";
    const brightnessNote = find(root, "#bar-brightness-unavailable");
    if (brightnessNote) brightnessNote.hidden = hasBrightness;
    if (brightnessRow) brightnessRow.hidden = !hasBrightness;
    if (brightnessSlider) {
      brightnessSlider.hidden = !hasBrightness;
      brightnessSlider.disabled = !hasBrightness;
      if (hasBrightness && (root.ownerDocument || document).activeElement !== brightnessSlider) {
        brightnessSlider.value = String(status.brightness);
      }
    }
    if (brightnessLabel && hasBrightness) brightnessLabel.textContent = `${status.brightness}%`;

    const dnd = find(root, "#bar-notif-focus");
    if (dnd) {
      dnd.dataset.on = String(status.dnd);
      dnd.setAttribute("aria-pressed", String(status.dnd));
      // Named for what the platform actually does. "Focus" would promise schedules and
      // app rules that Windows has no API for.
      dnd.title = status.dnd ? "Notifications are suppressed" : "Suppress notifications";
    }
    const dndState = find(root, "#bar-notif-focus-state");
    if (dndState) dndState.textContent = status.dnd ? "On" : "Off";

    // The SSID is the name a person knows a Wi-Fi link by; the adapter's own name
    // is the detail under it. Ethernet has no SSID, so its adapter name is the
    // title and "Ethernet" the detail - and when the two are the same word it is
    // printed once rather than as "Ethernet Ethernet".
    const adapterRow = (adapter) => {
      const wifi = adapter.kind === "wifi";
      const name = wifi && adapter.ssid ? adapter.ssid : adapter.name;
      // "Wired" rather than "Ethernet" when the adapter is already called
      // Ethernet: the row should add a fact, not repeat the title.
      const kind = wifi ? "Wi-Fi" : adapter.kind === "ethernet" ? "Wired" : "Network";
      return {
        name,
        kind: kind === name ? "" : kind,
        tone: adapter.connected ? "on" : "off",
        // A connected adapter is an answer; a disconnected one is a door. The
        // host opens Windows' network page for it - the bar cannot enable it.
        action: adapter.connected ? "" : "system-network",
      };
    };
    const connected = status.networks.filter((adapter) => adapter.connected);
    const available = status.networks.filter((adapter) => !adapter.connected);
    renderList(find(root, "#bar-net-connected"), connected.map(adapterRow));
    renderList(find(root, "#bar-net-available"), available.map(adapterRow));
    // Titles earn their ink only when the list is actually split; one group
    // under a heading that repeats the header is noise.
    const grouped = connected.length > 0 && available.length > 0;
    const connectedTitle = find(root, "#bar-net-connected-title");
    if (connectedTitle) connectedTitle.hidden = !grouped;
    const availableTitle = find(root, "#bar-net-available-title");
    if (availableTitle) availableTitle.hidden = !grouped;

    renderList(
      find(root, "#bar-bt-list"),
      status.bluetoothDevices.map((name) => ({ name, kind: "" })),
    );
    // A section with no rows still says why: "not available" and "off" are
    // different answers from an empty list, and a heading that vanishes makes
    // the panel look half-built.
    const btRadio = status.radios.find((entry) => entry.kind === "bluetooth");
    const btNote = find(root, "#bar-bt-note");
    if (btNote) {
      btNote.textContent = !btRadio
        ? "Not available on this PC"
        : !btRadio.on
          ? "Bluetooth is off"
          : status.bluetoothDevices.length
            ? ""
            : "No devices";
      btNote.hidden = !btNote.textContent;
    }
    const netNote = find(root, "#bar-net-note");
    if (netNote) {
      // The header already says Online/Local/Offline; the note is only for a
      // state the header cannot express - nothing to list at all.
      netNote.textContent =
        status.networks.length === 0 ? "No network adapters" : "";
      netNote.dataset.on = "false";
      netNote.hidden = !netNote.textContent;
    }
    return true;
  }

  /** Apply a state to an element, usually document.documentElement. */
  function apply(root, next) {
    if (!root || !next) return false;
    // Never inherit the strip's sampled ink. The host resolves explicit
    // Black/White ahead of the saved light/dark palette for every menu.
    root.dataset.popupTheme = next.popupTheme || next.theme || "dark";
    root.dataset.popupAcrylic = next.popupAcrylic ? "true" : "false";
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
    root.style.setProperty("--bar-menu-room", `${next.menuRoom}px`);
    applyStatus(root, next.status);
    renderControlCenter(root, next.status);
    renderNotifications(root, next.status);
    renderVolumePanel(root, next.status);
    applyMenu(root, next.menu);
    applyUpdate(root, next.update);
    applyDockAutoHide(root, next.dockAutoHide);
    // Rendering can change a menu's bounds. Never apply a delayed receipt
    // measured against a different size, DPI generation or closed panel.
    applyPopupGlass(root, next.popupGlassKey);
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
   * The month grid in the notification panel.
   *
   * The grid is a pure function first and the DOM second: month boundaries and
   * leap years are the part that breaks, and they are testable without a browser.
   */
  function startCalendar(root) {
    const grid = root.querySelector("#bar-cal-grid");
    const weekdays = root.querySelector("#bar-cal-weekdays");
    const title = root.querySelector("#bar-cal-title");
    if (!grid || !title) return null;

    let firstDay = 0;
    try {
      const info =
        typeof Intl !== "undefined" && Intl.Locale
          ? new Intl.Locale(navigator.language).weekInfo
          : null;
      if (info && typeof info.firstDay === "number") firstDay = info.firstDay % 7;
    } catch (_) {}

    if (weekdays) {
      weekdays.replaceChildren();
      const format = new Intl.DateTimeFormat(undefined, { weekday: "short" });
      // 2024-01-07 was a Sunday; stepping from it uses the locale's own names.
      for (let i = 0; i < 7; i++) {
        const cell = document.createElement("span");
        cell.className = "bar-cal-weekday";
        cell.textContent = format.format(new Date(2024, 0, 7 + ((firstDay + i) % 7))).slice(0, 2);
        weekdays.appendChild(cell);
      }
    }

    const today = new Date();
    let view = new Date(today.getFullYear(), today.getMonth(), 1);

    function paint() {
      title.textContent = new Intl.DateTimeFormat(undefined, {
        month: "long",
        year: "numeric",
      }).format(view);
      grid.replaceChildren();
      for (const cell of calendarGrid(view.getFullYear(), view.getMonth(), firstDay)) {
        const day = document.createElement("span");
        day.className = "bar-cal-day";
        day.textContent = String(cell.day);
        day.setAttribute("role", "gridcell");
        day.dataset.inMonth = cell.inMonth ? "true" : "false";
        day.dataset.today =
          cell.inMonth &&
          cell.day === today.getDate() &&
          view.getMonth() === today.getMonth() &&
          view.getFullYear() === today.getFullYear()
            ? "true"
            : "false";
        grid.appendChild(day);
      }
    }

    const prev = root.querySelector("#bar-cal-prev");
    const next = root.querySelector("#bar-cal-next");
    if (prev) {
      prev.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        view = new Date(view.getFullYear(), view.getMonth() - 1, 1);
        paint();
      });
    }
    if (next) {
      next.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        view = new Date(view.getFullYear(), view.getMonth() + 1, 1);
        paint();
      });
    }
    paint();
    return { paint };
  }

  /**
   * Six weeks of cells for a month, starting on `firstDay` (0 = Sunday).
   *
   * Fixed six rows so the calendar does not change height as months change: the
   * popup's clickable region follows its height, and a jump on every arrow press
   * would be a region resize for a cosmetic reason.
   */
  function calendarGrid(year, month, firstDay = 0) {
    const first = new Date(year, month, 1);
    const offset = (first.getDay() - firstDay + 7) % 7;
    const days = new Date(year, month + 1, 0).getDate();
    const previousDays = new Date(year, month, 0).getDate();
    const cells = [];
    for (let i = 0; i < 42; i++) {
      const index = i - offset;
      if (index < 0) {
        cells.push({ day: previousDays + index + 1, inMonth: false });
      } else if (index >= days) {
        cells.push({ day: index - days + 1, inMonth: false });
      } else {
        cells.push({ day: index + 1, inMonth: true });
      }
    }
    return cells;
  }

  /**
   * The clock, formatted in the user's own locale and 12/24-hour habit.
   *
   * `Intl.DateTimeFormat` with only hour and minute is the whole rule: it reads
   * the system's short-time pattern, so a 24-hour locale gets "14:05" and a
   * 12-hour one "2:05 PM" without this file deciding. The timer is re-armed at the
   * next whole second rather than every 1000 ms from now, so the minute cannot
   * drift a second later each hour. It is not stopped while the document is
   * hidden: WebView2 can mark a perfectly visible strip as occluded, and the
   * clock then froze at the minute it went quiet.
   */
  function startClock(root) {
    const el = root.querySelector("#bar-clock");
    if (!el) return null;
    const timeEl = root.querySelector("#bar-time") || el;
    const dateEl = root.querySelector("#bar-date");
    const format = new Intl.DateTimeFormat(undefined, {
      hour: "numeric",
      minute: "2-digit",
    });
    // The date is a second question, so it is shorter than the time and drops
    // first on a narrow strip (bar.css). Both read the system's own patterns.
    const formatDate = new Intl.DateTimeFormat(undefined, {
      weekday: "short",
      month: "short",
      day: "numeric",
    });
    const formatFull = new Intl.DateTimeFormat(undefined, {
      dateStyle: "full",
      timeStyle: "short",
    });
    // Format on demand too: a popup-only WebView may throttle its DOM timer.
    if (typeof window !== "undefined") {
      window.__NEX_BAR_CLOCK__ = () => {
        const at = new Date();
        return [formatDate.format(at), format.format(at)];
      };
    }
    let timer = null;

    function tick() {
      const at = new Date();
      timeEl.textContent = format.format(at);
      if (dateEl) dateEl.textContent = formatDate.format(at);
      el.title = formatFull.format(at);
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
    return parkAction(action);
  }

  /** Leave an action in its slot; false when there is no window to leave it in. */
  function parkAction(action) {
    if (typeof window === "undefined") return false;
    try {
      window.__NEX_BAR_CMD__ = String(action || "");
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
    parkAction,
    parkPopup,
    startActions,
    find,
    statusValue,
    applyStatus,
    menuList,
    applyMenu,
    applyUpdate,
    startPopups,
    nativePopupRouter,
    menuFocusIndex,
    popupLeft,
    startCalendar,
    calendarGrid,
    renderControlCenter,
    renderNotifications,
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
    startCalendar(document);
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
