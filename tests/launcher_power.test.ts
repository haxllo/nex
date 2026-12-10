import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { expect, it, vi } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");
const start = source.indexOf("  function makePowerUi(");
const end = source.indexOf("\n  const topPower", start);

function button() {
  const listeners = new Map<string, (e: unknown) => void>();
  return {
    textContent: "",
    classList: { add: vi.fn(), remove: vi.fn(), toggle: vi.fn() },
    closest() { return this; },
    querySelector() { return this; },
    addEventListener(type: string, cb: (e: unknown) => void) { listeners.set(type, cb); },
    click(dataset = {}, detail = 1) {
      listeners.get("click")?.({ stopPropagation: vi.fn(), detail, target: { closest: () => ({ dataset }) } });
    },
  };
}

it.each([["shutdown", "Shut down"], ["restart", "Restart"], ["signout", "Log out"]])(
  "only posts %s on a new, explicit confirmation",
  (action, label) => {
    const post = vi.fn();
    const make = runInNewContext(source.slice(start, end) + "\nmakePowerUi", {
      post, measure: vi.fn(), input: { focus: vi.fn() },
    });
    const [btn, panel, menu, confirm, title, yes] = Array.from({ length: 6 }, button);
    make(btn, panel, menu, confirm, title, yes);
    btn.click();
    menu.click({ power: action });
    expect(title.textContent).toBe(label + " now?");
    confirm.click({ confirm: "yes" }, 2);
    confirm.click({ confirm: "no" });
    confirm.click({ confirm: "yes" });
    expect(post).not.toHaveBeenCalled();
    menu.click({ power: action });
    confirm.click({ confirm: "yes" });
    confirm.click({ confirm: "yes" });
    expect(post.mock.calls).toEqual([["powerAction", action]]);
  },
);
