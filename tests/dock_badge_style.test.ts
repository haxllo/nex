import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it("uses the paired foreground on the dock window-count accent", () => {
  const css = readFileSync(new URL("../apps/core/assets/style.css", import.meta.url), "utf8");
  const badge = css.match(/\.dock-item\[data-count\]::before\s*\{([^}]+)\}/)?.[1];
  expect(badge).toMatch(/(?:^|;)\s*background:\s*var\(--accent\)\s*;/);
  expect(badge).toMatch(/(?:^|;)\s*color:\s*var\(--accent-fg\)\s*;/);
});
