import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");

function fixture() {
  const env = {
    dock: { hidden: false }, dockEpoch: 7, hideDockWindows: vi.fn(), post: vi.fn(),
    appLibrary: { index: 0, pages: 2, total: 100 } as object | null,
    paintedRowsRevision: 42, paintedQuery: "", rows: [{ selectable: false }, { selectable: true }],
    searchComposing: false, input: { value: "", focus: vi.fn() },
  };
  const names = ["bindDockLibrary", "changeAppPage", "submitRow"];
  const functions = names.map(name => {
    const start = source.indexOf("  function " + name + "(");
    return source.slice(start, source.indexOf("\n  }", start) + 4);
  });
  return { env, ...runInNewContext(functions.join("\n") + "\n({" + names.join(",") + "})", env) };
}

describe("All apps", () => {
  it("never replays a press from a previous dock or a canceled press", () => {
    const { env, bindDockLibrary } = fixture();
    const button: any = {};
    bindDockLibrary(button);
    button.onpointerdown({ button: 0 });
    env.dockEpoch++;
    button.onclick({ detail: 1 });
    button.onpointerdown({ button: 0 });
    button.onpointercancel();
    button.onclick({ detail: 1 });
    expect(env.post).not.toHaveBeenCalled();
    button.onclick({ detail: 0 });
    expect(env.post).toHaveBeenCalledExactlyOnceWith("dockAllApps", 8);
  });

  it("pages only the displayed library and keeps typing focused", () => {
    const { env, changeAppPage } = fixture();
    changeAppPage(false, 42);
    changeAppPage(true, 41);
    env.input.value = "in flight";
    changeAppPage(true, 42);
    expect(env.post).not.toHaveBeenCalled();
    env.input.value = "";
    changeAppPage(true, 42);
    expect(env.post).toHaveBeenCalledExactlyOnceWith("appsNext", 42);
    expect(env.input.focus).toHaveBeenCalledOnce();
  });

  it("does not launch headers, pending edits, composing text, or bare positions", () => {
    const { env, submitRow } = fixture();
    submitRow(0);
    env.input.value = "x";
    submitRow(1);
    env.input.value = "";
    env.searchComposing = true;
    submitRow(1);
    expect(env.post).not.toHaveBeenCalled();
    env.searchComposing = false;
    submitRow(1);
    expect(env.post).toHaveBeenCalledExactlyOnceWith("resultAction", {
      index: 1, query: "", revision: 42, action: "open",
    });
    env.appLibrary = null;
    submitRow(1);
    expect(env.post).toHaveBeenLastCalledWith("submit", 1);
  });
});
