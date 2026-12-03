import { describe, expect, it } from "vitest";
import "../apps/core/assets/bar.js";

const { state, apply, receive, heightPx } = (globalThis as typeof globalThis & {
  NexBar: {
    state: (message: unknown) => {
      theme: string | null;
      material: string | null;
      surface: string | null;
      foreground: string | null;
      border: string | null;
      height: number;
      native: boolean;
    } | null;
    apply: (root: FakeRoot, next: unknown) => boolean;
    receive: (root: FakeRoot, message: unknown) => boolean;
    heightPx: (value: unknown) => number;
  };
}).NexBar;

type FakeRoot = {
  dataset: Record<string, string>;
  style: { setProperty: (name: string, value: string) => void };
  vars: Map<string, string>;
};

// The gate runs in the node environment, so there is no document to apply to.
// A root that records what was set is enough: the page's whole job is turning
// one message into these four properties.
function fakeRoot(): FakeRoot {
  const vars = new Map<string, string>();
  return {
    dataset: {},
    style: { setProperty: (name: string, value: string) => vars.set(name, value) },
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
