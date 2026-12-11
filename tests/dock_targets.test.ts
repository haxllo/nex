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
  runInNewContext("(" + bind + ")", { post, dockItems: { children: [button] } })(node);
  return { button, node, post, one, two };
}

describe("dock actions are captured by window identity", () => {
  it.each([[0, "dockActivate"], [1, "dockMinimize"]] as const)(
    "does not retarget button %s when an app's active window changes during a press", (mouse, verb) => {
      const { button, node, post, one, two } = fixture();
      button.onpointerdown({ button: mouse });
      node.target = two;
      (mouse === 0 ? button.onclick : button.onauxclick)({ button: mouse, detail: 1, preventDefault() {} });
      expect(post).toHaveBeenCalledExactlyOnceWith(verb, one);
    },
  );
  it("keyboard activation uses the currently displayed window, not an abandoned press", () => {
    const { button, node, post, two } = fixture();
    button.onpointerdown({ button: 0 });
    node.target = two;
    button.onclick({ button: 0, detail: 0 });
    expect(post).toHaveBeenCalledExactlyOnceWith("dockActivate", two);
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
    expect(post).toHaveBeenCalledExactlyOnceWith("dockMinimize", two);
  });
});
