import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { expect, it, vi } from "vitest";

const js = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");
function source(name: string) {
  const start = js.indexOf("  function " + name + "(");
  if (start < 0) throw new Error("Missing " + name);
  return js.slice(start, js.indexOf("\n  }", start) + 4);
}
function element(tag: string) {
  return { tag, dataset: {}, style: {}, classList: { add: vi.fn() },
    setAttribute: vi.fn(), appendChild: vi.fn(), addEventListener: vi.fn(),
  };
}

it("fallback tiles use a thumbnail or literal text; hover selects and click copies the current slot", () => {
  const post = vi.fn(), setSelected = vi.fn();
  const build = runInNewContext(source("rowClassName") + "\n" + source("buildRow") + "\nbuildRow",
    { document: { createElement: element }, post, setSelected, selected: 0 });
  const image = build("test", { role: "clipboard_history", tileSize: "large", clipboardThumbnail: "data:image/png;base64,AA==" }, 0, false);
  expect(image.className).toContain("tile-large");
  expect(image.appendChild.mock.calls[0][0]).toMatchObject({ tag: "img", src: "data:image/png;base64,AA==" });
  const text = build("test2", { role: "clipboard_history", tileSize: "small", title: "<b>fixture</b>" }, 1, true);
  expect(text.appendChild.mock.calls[0][0]).toMatchObject({ tag: "div", textContent: "<b>fixture</b>" });
  const handlers = Object.fromEntries(image.addEventListener.mock.calls);
  image.dataset.index = "3";
  handlers.mousemove();
  expect(setSelected).toHaveBeenLastCalledWith(3, false);
  expect(post).not.toHaveBeenCalled();
  handlers.click();
  expect(post.mock.calls).toEqual([["submit", 3]]);
});
