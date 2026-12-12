import { describe, expect, it, vi } from "vitest";
import "../apps/core/assets/bar.js";

const { state, apply, receive, heightPx, send, parkAction, parkPopup, statusValue, calendarGrid } = (globalThis as typeof globalThis & {
  NexBar: {
    state: (message: unknown) => {
      theme: string | null;
      material: string | null;
      surface: string | null;
      foreground: string | null;
      border: string | null;
      height: number;
      menuRoom: number;
      native: boolean;
    } | null;
    apply: (root: FakeRoot, next: unknown) => boolean;
    receive: (root: FakeRoot, message: unknown) => boolean;
    heightPx: (value: unknown) => number;
    send: (root: FakeRoot, action: string) => boolean;
    parkAction: (action: string) => boolean;
    parkPopup: (value: string) => boolean;
    statusValue: (raw: unknown) => {
      link: string;
      microphone: { percent: number; muted: boolean } | null;
      inputDevices: Array<{ id: string; name: string; active: boolean }>;
      notifications: Array<{ id: number; app: string }>;
      notificationsAvailable: boolean | null;
    };
    calendarGrid: (
      year: number,
      month: number,
      firstDay?: number,
    ) => Array<{ day: number; inMonth: boolean }>;
  };
}).NexBar;

type FakeRoot = {
  dataset: Record<string, string>;
  style: { setProperty: (name: string, value: string) => void; removeProperty: (name: string) => void };
  vars: Map<string, string>;
};

// The gate runs in the node environment, so there is no document to apply to.
// A root that records what was set is enough: the page's whole job is turning
// one message into these four properties.
function fakeRoot(): FakeRoot {
  const vars = new Map<string, string>();
  return {
    dataset: {},
    style: { setProperty: (name: string, value: string) => vars.set(name, value), removeProperty: (name: string) => vars.delete(name) },
    vars,
  };
}

function barState(v: Record<string, unknown>) {
  return { t: "barState", v };
}

describe("bar page state", () => {
  it("applies the host's palette as CSS custom properties", () => {
    const root = fakeRoot();
    const applied = receive(
      root,
      barState({
        theme: "light",
        material: "opaque",
        surface: "#fafafa",
        foreground: "#373737",
        border: "rgba(0, 0, 0, 0.08)",
        height: 30,
      }),
    );

    expect(applied).toBe(true);
    expect(root.dataset.theme).toBe("light");
    expect(root.dataset.barMaterial).toBe("opaque");
    expect(root.vars.get("--bar-surface")).toBe("#fafafa");
    expect(root.vars.get("--bar-foreground")).toBe("#373737");
    expect(root.vars.get("--bar-border")).toBe("rgba(0, 0, 0, 0.08)");
    expect(root.vars.get("--bar-height")).toBe("30px");
  });

  it("keeps an opaque surface when the theme disagrees", () => {
    // The rule is the panel's: an opaque mode wins over light/dark. The page
    // does not re-derive it - it paints what it was given - so a light theme
    // with a black opaque surface must stay black.
    const root = fakeRoot();
    receive(
      root,
      barState({
        theme: "light",
        material: "opaque",
        surface: "#121212",
        foreground: "#f3f3f3",
        height: 30,
      }),
    );

    expect(root.dataset.theme).toBe("light");
    expect(root.vars.get("--bar-surface")).toBe("#121212");
  });

  it("drops the surface only when a refracted pane is live", () => {
    // The page's whole part in the material: the host says whether the glass
    // worker's pane is behind the strip, and the page obeys. True drops the
    // painted surface so refracted pixels show through; false paints the opaque
    // token, which is the fallback for the frame before the pane lands and for a
    // device that went away after it did.
    const live = fakeRoot();
    receive(live, barState({ theme: "dark", material: "glass", native: true }));
    expect(live.dataset.barNative).toBe("true");

    const fallback = fakeRoot();
    receive(fallback, barState({ theme: "dark", material: "glass", native: false }));
    expect(fallback.dataset.barNative).toBe("false");

    // A message with no `native` field is the fallback too, not a stale true: an
    // older host or a lost pane must not leave the strip transparent over nothing.
    expect(state(barState({}))!.native).toBe(false);
    const absent = fakeRoot();
    receive(absent, barState({}));
    expect(absent.dataset.barNative).toBe("false");
  });

  it("never recolours an open popup based on the strip's wallpaper sample", () => {
    const root = fakeRoot();
    for (const material of ["opaque", "acrylic", "glass"]) {
      receive(root, barState({ material, theme: "light", popupTheme: "dark", native: true, glassLight: true }));
      expect(root.dataset.theme).toBe("light");
      expect(root.dataset.popupTheme).toBe("dark");
    }
  });

  it("exposes backdrop pixels only for an independently confirmed acrylic popup", () => {
    const root = fakeRoot();
    receive(root, barState({ material: "acrylic", native: false, popupAcrylic: true }));
    expect(root.dataset.popupAcrylic).toBe("true");
    for (const stale of [
      { material: "glass", popupAcrylic: true },
      { material: "opaque", popupAcrylic: true },
      { material: "acrylic", native: true },
      { material: "acrylic", popupAcrylic: "true" }
    ]) {
      receive(root, barState(stale));
      expect(root.dataset.popupAcrylic).toBe("false");
    }
  });

  it("only clears the visible Glass panel at its own committed rectangle", () => {
    const a = {left: 44.4, top: 38.2, width: 241.9, height: 100.3};
    const panel = {dataset: {} as Record<string,string>, hidden: false, getBoundingClientRect: () => a};
    const hidden = {...panel, dataset: {} as Record<string,string>, hidden: true};
    const root = Object.assign(fakeRoot(), {querySelectorAll: (s: string) => s === ".bar-menu" ? [panel,hidden] : []});
    const value = {material:"glass", native:true, popupGlassRect:[2842,2445,15482,6419]};
    receive(root, barState(value));
    expect(panel.dataset.popupGlass).toBe("2842,2445,15482,6419");
    expect(hidden.dataset.popupGlass).toBeUndefined();
    for (const patch of [{native:false},{material:"acrylic"},{popupGlassRect:null},
      {popupGlassRect:[44,38,242,101]},{popupGlassRect:[44,38,242,"100"]}]) {
      receive(root, barState({...value, ...patch}));
      expect(panel.dataset.popupGlass).toBeUndefined();
    }
    // Even an edge change that would round to the same integer DIP revokes the receipt.
    a.height += 0.1;
    receive(root, barState(value));
    expect(panel.dataset.popupGlass).toBeUndefined();
  });

  it("sets the height in device-independent pixels", () => {
    // bar_height_px(dpi) / dpi: the host already divided, so 30 stays 30 on a
    // 125% monitor rather than becoming 37.5 CSS pixels.
    const root = fakeRoot();
    receive(root, barState({ height: 30 }));
    expect(root.vars.get("--bar-height")).toBe("30px");
  });

  it("falls back to a drawable row when the height is nonsense", () => {
    expect(heightPx(0)).toBe(30);
    expect(heightPx(-4)).toBe(30);
    expect(heightPx(undefined)).toBe(30);
    expect(heightPx("tall")).toBe(30);
    expect(heightPx(29.6)).toBe(30);
    expect(heightPx(38)).toBe(38);
  });

  it("caps popups in the room the host reports", () => {
    // The window is taller than the strip so a popup can hang below it; the page
    // must not assume a number of its own, or a taller window still clips at the
    // old cap.
    const root = fakeRoot();
    receive(root, barState({ height: 30, menuRoom: 420 }));
    expect(root.vars.get("--bar-menu-room")).toBe("420px");

    // Missing or nonsense is the old 300, never a zero-height popup.
    const fallback = fakeRoot();
    receive(fallback, barState({ menuRoom: "tall" }));
    expect(fallback.vars.get("--bar-menu-room")).toBe("300px");
  });

  it("ignores a message meant for the panel", () => {
    // One environment serves both pages, so the bar sees the panel's state as
    // well. Ignoring it must not clear the strip or be treated as a failure.
    const root = fakeRoot();
    expect(receive(root, { t: "state", v: { rows: [] } })).toBe(false);
    expect(root.vars.size).toBe(0);
  });

  it("ignores a malformed message instead of throwing", () => {
    for (const message of [null, undefined, 1, "barState", {}, { t: "barState" }, { t: "barState", v: 2 }]) {
      expect(state(message as unknown)).toBe(null);
    }
    expect(state(barState({}))).not.toBe(null);
  });

  it("refuses to apply nothing", () => {
    const root = fakeRoot();
    expect(apply(root, null)).toBe(false);
    expect(root.vars.size).toBe(0);
  });
});

describe("bar status", () => {
  it("reads both endpoint lists and the microphone", () => {
    const s = statusValue({
      audio: { percent: 40, muted: true },
      microphone: { percent: 60, muted: false },
      outputDevices: [{ id: "o", name: "Speakers", active: true }],
      inputDevices: [{ id: "i", name: "Microphone", active: false }],
    });
    expect(s.microphone).toEqual({ percent: 60, muted: false });
    expect(s.inputDevices).toEqual([{ id: "i", name: "Microphone", active: false }]);
  });

  it("shows the wired glyph only for a connected Ethernet adapter", () => {
    expect(
      statusValue({ networks: [{ name: "Ethernet", kind: "ethernet", connected: true }] }).link,
    ).toBe("ethernet");
    // Present but unplugged is not the link the machine is using.
    expect(
      statusValue({ networks: [{ name: "Ethernet", kind: "ethernet", connected: false }] }).link,
    ).toBe("none");
    // A connected Wi-Fi wins when no wired adapter is connected.
    expect(
      statusValue({
        networks: [
          { name: "Ethernet", kind: "ethernet", connected: false },
          { name: "Wi-Fi", kind: "wifi", connected: true },
        ],
      }).link,
    ).toBe("wifi");
  });
});

describe("bar notifications", () => {
  it("reads the shell's toast history and keeps unknown access distinct", () => {
    const allowed = statusValue({
      notifications: [{ id: 7, app: "Discord", title: "Hi", body: "there", created: 100 }],
      notificationsAvailable: true,
    });
    expect(allowed.notificationsAvailable).toBe(true);
    expect(allowed.notifications[0].id).toBe(7);
    expect(allowed.notifications[0].app).toBe("Discord");

    // null, not false: the host has not asked Windows yet, so the page must not
    // claim a refusal it has not received.
    expect(statusValue({}).notificationsAvailable).toBe(null);
    expect(statusValue({ notificationsAvailable: false }).notificationsAvailable).toBe(false);
    // A row without an id cannot be dismissed, so it is not a row.
    expect(statusValue({ notifications: [{ app: "x" }] }).notifications).toEqual([]);
  });
});

describe("calendar grid", () => {
  it("starts the week on the locale's first day", () => {
    // 1 Dec 2026 is a Tuesday.
    const sunday = calendarGrid(2026, 11, 0);
    expect(sunday).toHaveLength(42);
    expect(sunday[0]).toEqual({ day: 29, inMonth: false });
    expect(sunday[2]).toEqual({ day: 1, inMonth: true });

    const monday = calendarGrid(2026, 11, 1);
    expect(monday[0]).toEqual({ day: 30, inMonth: false });
    expect(monday[1]).toEqual({ day: 1, inMonth: true });
  });

  it("counts a leap February and a common one", () => {
    expect(calendarGrid(2028, 1, 0).filter((cell) => cell.inMonth)).toHaveLength(29);
    expect(calendarGrid(2026, 1, 0).filter((cell) => cell.inMonth)).toHaveLength(28);
  });
});

describe("bar command slots", () => {
  it("keeps command payloads out of the document title", () => {
    const fakeWindow: Record<string, unknown> = { chrome: { webview: {} } };
    const fakeDocument = { title: "Nex" };
    vi.stubGlobal("window", fakeWindow);
    vi.stubGlobal("document", fakeDocument);
    try {
      expect(send(fakeRoot(), "launch|fixture-private-path")).toBe(true);
      expect(fakeWindow.__NEX_BAR_CMD__).toBe("launch|fixture-private-path");
      expect(fakeDocument.title).toBe("Nex");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("keeps the popup rectangle and the action apart", () => {
    // One click can produce both: a menu row closes its popup and then runs.
    // With one slot the second write erased the first - either the row was lost,
    // or the window's clickable region stayed expanded over an app with no popup
    // in front of it.
    const fakeWindow: Record<string, unknown> = {};
    (globalThis as unknown as { window: Record<string, unknown> }).window = fakeWindow;
    try {
      expect(parkPopup("menuclosed")).toBe(true);
      expect(parkAction("menu|updates")).toBe(true);
      expect(fakeWindow.__NEX_BAR_POPUP__).toBe("menuclosed");
      expect(fakeWindow.__NEX_BAR_CMD__).toBe("menu|updates");
    } finally {
      delete (globalThis as unknown as { window?: Record<string, unknown> }).window;
    }
  });
});

describe("GPUI's popup-only companion", () => {
  const ids = ["bar-menu", "bar-network", "bar-bluetooth", "bar-sound", "bar-cc", "bar-clock-button"];
  type Entry = {toggle: {id: string}; panel: {hidden: boolean}};
  const {nativePopupRouter} = (globalThis as unknown as {NexBar: {
    nativePopupRouter(entries: Entry[], open: (entry: Entry) => void, close: (focus: boolean) => void): ((id: string) => boolean) | undefined;
  }}).NexBar;
  it("requires every feature and routes only to its own real popup", () => {
    const entries = [...ids, "bar-update"].map(id => ({toggle: {id},panel: {hidden:true}}));
    const open = vi.fn((e: Entry) => { e.panel.hidden=false; });
    const close = vi.fn(() => { for (const e of entries) e.panel.hidden=true; });
    expect(nativePopupRouter(entries.slice(1),open,close)).toBeUndefined();
    const toggle=nativePopupRouter(entries,open,close)!;
    for (const [index,id] of ids.entries()) {
      expect(toggle(id)).toBe(true);
      expect(open).toHaveBeenLastCalledWith(entries[index], undefined);
      expect(toggle(id)).toBe(true);
      expect(close).toHaveBeenLastCalledWith(false);
    }
    for (const bad of ["bar-update", "search", "#bar-cc", "menu|quit", "toString"]) expect(toggle(bad)).toBe(false);
    expect(open).toHaveBeenCalledTimes(ids.length);
    expect(close).toHaveBeenCalledTimes(ids.length);
  });
});

describe("AppBar dropdown interaction", () => {
  const bar = (globalThis as unknown as {NexBar: {
    menuFocusIndex(key: string, current: number, count: number): number;
    statusValue(value: unknown): { brightness: number | null };
  }}).NexBar;

  it("navigates menu commands without selecting one or taking over dialog keys", () => {
    expect(bar.menuFocusIndex("ArrowDown", 2, 3)).toBe(0);
    expect(bar.menuFocusIndex("ArrowUp", 0, 3)).toBe(2);
    expect(bar.menuFocusIndex("ArrowDown", -1, 3)).toBe(0);
    expect(bar.menuFocusIndex("Home", 1, 3)).toBe(0);
    expect(bar.menuFocusIndex("End", 1, 3)).toBe(2);
    for (const key of ["Enter", "Tab", " ", "Escape"]) {
      expect(bar.menuFocusIndex(key, 0, 3)).toBe(-1);
    }
    expect(bar.menuFocusIndex("End", 1, 0)).toBe(-1);
  });

  it("distinguishes an actual zero brightness from an unsupported display", () => {
    for (const invalid of [null, undefined, false, "", -1, 101]) {
      expect(bar.statusValue({ brightness: invalid }).brightness).toBeNull();
    }
    expect(bar.statusValue({brightness: 0}).brightness).toBe(0);
    expect(bar.statusValue({brightness: 62}).brightness).toBe(62);
  });
});

describe("menu bar popup placement", () => {
  const {popupLeft} = (globalThis as unknown as { NexBar: {
    popupLeft(anchor: unknown, panel: number, viewport: number): number | null
  } }).NexBar;
  it("opens left menus at the clicked label, not above the legacy status button", () => {
    for (const width of [1280, 1536, 1920]) {
      const edge = Math.round(10000 * 139 / width);
      expect(popupLeft({edge, start:true}, 288, width)).toBe(139);
      expect(popupLeft({edge: 9500, start:false}, 288, width)).toBe(Math.round(.95*width-288));
    }
  });
  it("keeps a popup on-screen at either edge and refuses malformed anchors", () => {
    expect(popupLeft({edge:0,start:false},288,680)).toBe(8);
    expect(popupLeft({edge:10000,start:true},288,680)).toBe(384);
    for (const bad of [undefined, {}, {edge:NaN,start:true}, {edge:10001,start:false}, {edge:100,start:"yes"}]) {
      expect(popupLeft(bad,288,680)).toBeNull();
    }
  });
});
