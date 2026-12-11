import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");
const start = source.indexOf("  function bindDockItemActions(");
if (start < 0) throw new Error("Dock button bindings missing");
const bind = source.slice(start, source.indexOf("\n  }", start) + 4);

function fixture() {
  const button = { dataset: {} } as any;
  const one = { hwnd: 4, thread: 10, pid: 15, generation: 1 };
  const two = { hwnd: 4, thread: 24, pid: 80, generation: 2 };
  const node = { button, target: one };
  const post = vi.fn();
  const env = { post, dockEpoch: 4, dockItems: { children: [button] } };
  runInNewContext("(" + bind + ")", env)(node);
  return { button, node, post, one, two, env };
}

describe("dock actions are captured by window identity", () => {
  it.each([[0, "dockActivate"], [1, "dockMinimize"]] as const)(
    "does not retarget button %s when an app's active window changes during a press", (mouse, verb) => {
      const { button, node, post, one, two } = fixture();
      button.onpointerdown({ button: mouse });
      node.target = two;
      (mouse === 0 ? button.onclick : button.onauxclick)({ button: mouse, detail: 1, preventDefault() {} });
      expect(post).toHaveBeenCalledExactlyOnceWith(verb, { epoch: 4, target: one });
    },
  );
  it("keyboard activation uses the currently displayed window, not an abandoned press", () => {
    const { button, node, post, two } = fixture();
    button.onpointerdown({ button: 0 });
    node.target = two;
    button.onclick({ button: 0, detail: 0 });
    expect(post).toHaveBeenCalledExactlyOnceWith("dockActivate", { epoch: 4, target: two });
  });
  it("rejects a pointer release after a canceled press or a dock → launcher → dock handoff", () => {
    const { button, post, env } = fixture();
    button.onpointerdown({ button: 0 });
    button.onpointercancel();
    button.onclick({ button: 0, detail: 1 });
    button.onpointerdown({ button: 0 });
    env.dockEpoch++;
    button.onclick({ button: 0, detail: 1 });
    expect(post).not.toHaveBeenCalled();
  });
  it("discarding a press dispatches nothing; right-click never minimizes", () => {
    const { button, node, post, two } = fixture();
    button.onpointerdown({ button: 1 });
    button.onpointercancel();
    node.target = two;
    button.onauxclick({ button: 2 });
    expect(post).not.toHaveBeenCalled();
    button.onpointerdown({ button: 1 });
    button.onauxclick({ button: 1, detail: 1, preventDefault() {} });
    expect(post).toHaveBeenCalledExactlyOnceWith("dockMinimize", { epoch: 4, target: two });
  });
});


const layout = source.slice(source.indexOf('  let dockEpoch ='), source.indexOf('  function hideDockWindows()'));
function layoutFixture() {
  const dock = { hidden: true, dataset: {}, getBoundingClientRect: () => ({ width: 125.5, height: 60 }) };
  const panel = { hidden: false };
  const dockWindows = { hidden: false, replaceChildren: vi.fn(), getBoundingClientRect: () => ({ height: 96 }) };
  const frames: (() => void)[] = [];
  const post = vi.fn();
  const apply = runInNewContext(layout + ';applyDockMode', {
    dock, dockWindows, dockRestore: null, post, $: () => panel, cancelAnimationFrame: vi.fn(),
    requestAnimationFrame: (cb: () => void) => frames.push(cb),
  });
  return { apply, post, frames, panel, dockWindows };
}

describe("dock frame ownership", () => {
  it("a late frame from the old presentation cannot expose its chooser or disturb the new frame", () => {
    const { apply, post, frames, panel, dockWindows } = layoutFixture();
    apply(true, false, 1, false);
    dockWindows.hidden = false;
    apply(false, false, null, false);
    expect(panel.hidden).toBe(false);
    apply(true, false, 2, false);
    expect(dockWindows.hidden).toBe(true);
    frames[0]();
    expect(post).not.toHaveBeenCalled();
    frames[1]();
    expect(post).toHaveBeenCalledExactlyOnceWith("dockFrame", { epoch: 2, w: 126, h: 60 });
  });

  it("measures a throttled page without an RAF and counts the current chooser's height", () => {
    const { apply, post, frames, dockWindows } = layoutFixture();
    apply(true, false, 4, false);
    dockWindows.hidden = false;
    apply(true, false, 4, true);
    expect(post).toHaveBeenCalledExactlyOnceWith("dockFrame", { epoch: 4, w: 126, h: 156 });
    apply(false, false, null, false);
    frames[0]();
    expect(post).toHaveBeenCalledTimes(1);
  });
});

function recoveryFixture() {
  const restore: any = { hidden: false, contains: (node: unknown) => node === restore, getBoundingClientRect: () => ({ left: 2, top: 4, width: 40, height: 40 }) };
  const doc = { elementFromPoint: () => restore };
  const post = vi.fn();
  const env = { dockRestore: restore, dockEpoch: 8, dockRecoveryPaintEpoch: 8, dock: { hidden: false }, document: doc, post };
  const snippet = source.slice(source.indexOf('  function reportDockRecovery('), source.indexOf('  function hideDockWindows()'));
  const pulse = runInNewContext(snippet + ';reportDockRecovery', env);
  return { restore, doc, post, env, pulse };
}

describe("dock taskbar recovery affordance", () => {
  it("does not renew a hidden, obscured or stale button", () => {
    const { restore, doc, post, env, pulse } = recoveryFixture();
    pulse(7);
    restore.hidden = true; pulse(8);
    restore.hidden = false; doc.elementFromPoint = () => null; pulse(8);
    doc.elementFromPoint = () => restore; env.dock.hidden = true; pulse(8);
    expect(post).not.toHaveBeenCalled();
    env.dock.hidden = false; pulse(8);
    expect(post).toHaveBeenCalledExactlyOnceWith("dockRecoveryAlive", 8);
  });
  it("restore works without app tiles and rejects a press carried from the previous presentation", () => {
    const { restore, post, env } = recoveryFixture();
    restore.onpointerdown({ button: 0 }); env.dockEpoch++;
    restore.onclick({ detail: 1 });
    expect(post).not.toHaveBeenCalled();
    restore.onclick({ detail: 0 });
    expect(post).toHaveBeenCalledExactlyOnceWith("dockRestoreTaskbar", 9);
  });
});
