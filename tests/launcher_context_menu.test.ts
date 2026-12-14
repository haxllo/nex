import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");

function section(start: string, end: string) {
  const at = source.indexOf(start);
  const to = source.indexOf(end, at);
  if (at < 0 || to < 0) throw new Error("Launcher context handler not found: " + start);
  return source.slice(at, to + end.length);
}

function fixture() {
  const listeners: Record<string, (e: any) => void> = {};
  const docListeners: Record<string, (e: any) => void> = {};
  const globals = {
    currentRows: [{ title: "Clicked", contextActions: ["open", "pin"] }, { title: "Hovered", contextActions: ["open"] }],
    selected: 1, paintedRowsRevision: 10, paintedQuery: "query", inCommandMode: false,
    ctxTarget: null as null | { index: number, revision: number, query: string, actions: string[], pinned: boolean },
    input: { value: "query", focus: vi.fn() }, post: vi.fn(),
    contextMenu: { contains: (target: any) => target?.inside === true, addEventListener: (k: string, fn: (e: any) => void) => { listeners[k] = fn; } },
    window: { addEventListener: (k: string, fn: (e: any) => void) => { listeners[k] = fn; } },
    document: { addEventListener: (k: string, fn: (e: any) => void) => { docListeners[k] = fn; } },
    setSelected: vi.fn(), hideContextMenu() { globals.ctxTarget = null; },
    showContextMenu(_x: number, _y: number, row: { contextActions: string[] }, target: any) {
      globals.ctxTarget = { ...target, actions: row.contextActions, pinned: true };
    },
  };
  const names = ["captureResultAction", "menuMatchesInput", "chosenResultAction"];
  const handlers = [
    section('  document.addEventListener("contextmenu", (e) => {', '\n  }, true);'),
    section('  function dismissContextMenuOutside(', 'document.addEventListener("click", dismissContextMenuOutside, true);'),
    section('  contextMenu.addEventListener("click", (e) => {', '\n  });'),
    section('  // Register before the launcher', '\n  }, true);'),
  ];
  runInNewContext([...names.map(n => section('  function ' + n + '(', '\n  }')), ...handlers].join("\n"), globals);
  function rightClick() {
    docListeners.contextmenu({ target: { closest: () => ({ dataset: { index: "0" } }) }, preventDefault() {}, stopPropagation() {} });
  }
  function choose(action: string) {
    listeners.click({ target: { closest: () => ({ dataset: { action } }) } });
  }
  return { globals, listeners, docListeners, rightClick, choose };
}

describe("captured result menu", () => {
  it("dismisses on outside press without consuming it or stealing focus", () => {
    const { globals, docListeners, rightClick } = fixture();
    const event = { target: { inside: true }, preventDefault: vi.fn(), stopImmediatePropagation: vi.fn() };
    rightClick();
    docListeners.pointerdown(event);
    expect(globals.ctxTarget).not.toBeNull();
    docListeners.pointerdown({ ...event, target: { inside: false } });
    expect(globals.ctxTarget).toBeNull();
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(event.stopImmediatePropagation).not.toHaveBeenCalled();
    expect(globals.input.focus).not.toHaveBeenCalled();
    expect(globals.post).not.toHaveBeenCalled();
    rightClick();
    docListeners.click({ ...event, target: { inside: false } });
    expect(globals.ctxTarget).toBeNull();
  });

  it("opens the right-clicked result, not the highlighted one, and opening the menu dispatches nothing", () => {
    const { globals, rightClick, choose } = fixture();
    rightClick();
    expect(globals.post).not.toHaveBeenCalled();
    expect(globals.selected).toBe(1);
    choose("open");
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("resultAction", { revision: 10, index: 0, query: "query", action: "open" });
  });

  it("binds Uninstall to the rendered registration revision, not a title or shell path", () => {
    const { globals, rightClick, choose } = fixture();
    const row = globals.currentRows[0];
    row.contextActions.push("uninstall");
    rightClick(); choose("uninstall");
    expect(globals.post).not.toHaveBeenCalled();
    Object.assign(row, { uninstallRevision: 5 });
    rightClick();
    Object.assign(row, { uninstallRevision: 6 });
    choose("uninstall");
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("resultAction", {
      index: 0, revision: 10, query: "query", action: "uninstall", uninstallRevision: 5,
    });
  });

  it("patches a visible cold result without rewriting an open menu or applying stale revisions", () => {
    const apply = runInNewContext("(" + section("  function applyContextCapabilities(", "\n  }") + ")");
    const row = { contextActions: ["open"], uninstallRevision: null };
    const openedActions = row.contextActions;
    const ready = [{ index: 0, actions: ["open", "managepackage"], revision: 7 }];
    apply(ready, 11, 12, [row]);
    expect(row.contextActions).toEqual(["open"]);
    apply(ready, 12, 12, [row]);
    expect(row.contextActions).toEqual(["open", "managepackage"]);
    expect(openedActions).toEqual(["open"]);
    expect(row.uninstallRevision).toBe(7);
  });

  it("sends a captured Manage request, never an uninstall or a renderer-supplied package URI", () => {
    const { globals, rightClick, choose } = fixture();
    Object.assign(globals.currentRows[0], { contextActions: ["managepackage"], uninstallRevision: 77 });
    rightClick(); choose("uninstall");
    expect(globals.post).not.toHaveBeenCalled();
    rightClick(); choose("managepackage");
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("resultAction", {
      index: 0, revision: 10, query: "query", action: "managepackage", uninstallRevision: 77,
    });
  });

  it("sends an explicit unpin without a title, filesystem path or URL", () => {
    const { globals, rightClick, choose } = fixture();
    rightClick();
    choose("pin");
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("resultAction", { revision: 10, index: 0, query: "query", action: "unpin" });
  });

  it("ignores replacement lists, pending query edits, and unavailable actions", () => {
    const { globals, rightClick, choose } = fixture();
    rightClick(); globals.paintedRowsRevision++; choose("open");
    rightClick(); globals.input.value = "new"; choose("open");
    globals.input.value = "query"; rightClick(); choose("uninstall");
    expect(globals.post).not.toHaveBeenCalled();
  });

  it("consumes held Escape after the menu closes, but allows the next fresh Escape", () => {
    const { globals, listeners, rightClick } = fixture();
    rightClick();
    const event = { key: "Escape", stopImmediatePropagation: vi.fn(), preventDefault: vi.fn() };
    listeners.keydown(event);
    listeners.keydown({ ...event, repeat: true });
    listeners.keydown(event);
    expect(globals.ctxTarget).toBe(null);
    expect(event.stopImmediatePropagation).toHaveBeenCalledTimes(2);
    expect(globals.input.focus).toHaveBeenCalledOnce();
    expect(globals.post).not.toHaveBeenCalled();
  });
});
