import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { expect, it } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/settings.js", import.meta.url), "utf8");

// Run the shipped Settings handlers. The DOM and WebView pipe are local.
function settings(values: Record<string, unknown> = {}) {
  const element = () => ({
    checked: false, disabled: false, value: "", textContent: "",
    classList: { add() {}, remove() {} },
    addEventListener() {}, appendChild() {}, replaceChildren() {},
    querySelector: () => ({ value: "", textContent: "" }),
  });
  const fields: Record<string, ReturnType<typeof element>> = {};
  const field = (id: string) => fields[id] ??= element();
  const messages: string[] = [];
  const page = {
    addEventListener() {},
    document: {
      documentElement: { dataset: {} },
      addEventListener() {}, querySelectorAll: () => [],
      createElement: element, getElementById: field,
    },
    chrome: { webview: { postMessage: (msg: string) => messages.push(msg) } },
  };
  const { applySettings, save, saveResult, syncDockControls } = runInNewContext(
    source + "\n;({applySettings:window.applySettings, save, saveResult:window.saveResult, syncDockControls})",
    { window: page, document: page.document },
  );
  applySettings({ dockEnabled: false, barEnabled: false, dockAutoHide: true, dockStatus: "off", ...values });
  return {
    field, saveResult, syncDockControls,
    submit() { save(); return JSON.parse(messages.at(-1)!).cfg; },
  };
}

it("allows Dock without AppBar, retains auto-hide and sends no independent gate", () => {
  const { field, submit, syncDockControls } = settings();
  expect(field("dockAutoHide").disabled).toBe(true);
  field("dockEnabled").checked = true;
  syncDockControls();
  expect(field("dockAutoHide")).toMatchObject({ checked: true, disabled: false });
  expect(field("dockHint").textContent).toContain("Save changes");
  const cfg = submit();
  expect(cfg.dockEnabled).toBe(true);
  expect(cfg).not.toHaveProperty("barEnabled");
  expect(cfg).not.toHaveProperty("taskbarGateEnabled");
});

it("keeps other edits when Restore turns off Dock in an open Settings window", () => {
  const { field, submit, saveResult } = settings({ dockEnabled: true, dockStatus: "leased" });
  field("barEnabled").checked = true;
  field("dockAutoHide").checked = false;
  saveResult({ dockRestored: true });
  expect(field("dockEnabled").checked).toBe(false);
  expect(field("dockAutoHide").disabled).toBe(true);
  const cfg = submit();
  expect(cfg).toMatchObject({ barEnabled: true, dockAutoHide: false });
  expect(cfg).not.toHaveProperty("dockEnabled");
});

it("distinguishes saving a request from Windows actually hiding its taskbar", () => {
  const { field, saveResult, submit } = settings({ dockEnabled: true });
  for (const [status, text] of [
    ["monitors", "only one display"], ["waiting", "Restore"], ["pending", "hasn’t hidden"],
    ["unavailable", "unavailable"], ["leased", "taskbar hidden"],
    ["conflict", "shortcut unavailable"], ["recoveryLost", "Recovery unavailable"],
    ["checking", "Checking"],
  ]) {
    saveResult({ dockStatus: status });
    expect(field("dockHint").textContent).toContain(text);
  }
  expect(submit()).not.toHaveProperty("dockEnabled");
});

it("a comparison session cannot grant or clear a saved opt-in", () => {
  const { field, submit } = settings({ dockEnabled: true, dockStatus: "comparison" });
  expect(field("dockEnabled").disabled).toBe(true);
  field("dockEnabled").checked = false;
  expect(submit()).not.toHaveProperty("dockEnabled");
});

it("makes the independent restore chord discoverable before and after enabling", () => {
  const settings = readFileSync(new URL("../apps/core/assets/settings.html", import.meta.url), "utf8");
  const dock = readFileSync(new URL("../apps/core/assets/index.html", import.meta.url), "utf8");
  const policy = readFileSync(new URL("../apps/core/src/overlay/shell_surface/recovery.rs", import.meta.url), "utf8");
  const chord = policy.match(/const SHORTCUT: &str = "([^"]+)"/)?.[1];
  expect(chord).toBe("Ctrl+Alt+Shift+F11");
  expect(settings).toContain('aria-describedby="dockHint dockShortcut"');
  expect(settings).toContain(`Restore shortcut: <strong>${chord}</strong>`);
  expect(dock).toContain(`title="Restore Windows taskbar (${chord})"`);
});
