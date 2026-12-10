import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");

function functionFromLauncher(name: string) {
  const start = source.indexOf(`  function ${name}(`);
  const end = source.indexOf("\n  }", start);
  if (start < 0 || end < 0) throw new Error(`Could not find launcher function ${name}`);
  return runInNewContext(`(${source.slice(start, end + 4)})`);
}

describe("launcher artwork", () => {
  it("does not retry assigning a fallback when that image itself errors", () => {
    const setIconFallback = functionFromLauncher("setIconFallback");
    let src = "invalid-source";
    let writes = 0;
    const img = { get src() { return src; }, set src(value) { writes++; src = value; } };
    setIconFallback(img, "bundled-fallback");
    setIconFallback(img, "bundled-fallback");

    expect(img.src).toBe("bundled-fallback");
    expect(writes).toBe(1);

    img.src = "fresh-cache-entry";
    setIconFallback(img, "bundled-fallback");
    expect(writes).toBe(3);
  });

  it("uses the exact WebView PNGs for the native artwork", () => {
    const artwork = {
      folder: "FOLDER_ICON",
      file: "FILE_PLACEHOLDER_ICON",
      "web-light": "WEB_ICON_LIGHT",
      "web-dark": "WEB_ICON_DARK",
      "missing-light": "PLACEHOLDER_ICON_LIGHT",
      "missing-dark": "PLACEHOLDER_ICON_DARK",
    };
    for (const [name, webConstant] of Object.entries(artwork)) {
      const start = source.indexOf(`const ${webConstant} = "data:image/png;base64,`);
      expect(start, webConstant).toBeGreaterThanOrEqual(0);
      const uri = source.slice(start).split('"')[1];
      const native = readFileSync(new URL(`../apps/core/assets/gpui-icons/${name}.png`, import.meta.url));
      expect(native.toString("base64"), name).toBe(uri.split(",")[1]);
    }
  });

  it("does not reuse a row's glyph when its command or URL changes", () => {
    const rowKey = functionFromLauncher("rowKey");
    const row = { role: "item", kind: "action", title: "Open", subtitle: "", icon: "" };
    expect(rowKey({ ...row, commandKind: "file" })).not.toBe(rowKey({ ...row, commandKind: "clipboard" }));
    expect(rowKey({ ...row, url: "https://one.test" })).not.toBe(rowKey({ ...row, url: "https://two.test" }));
  });
});
