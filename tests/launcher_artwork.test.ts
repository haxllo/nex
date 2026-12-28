import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

describe("launcher artwork", () => {
  it("keeps the six approved native fallback PNGs", () => {
    // Git blob digests from the last build that verified byte parity with
    // the legacy source images. No dependency on the removed launcher page.
    const artwork = {
      "file.png": "4df0d71ca8ee07e39bfc8a661d6acfbb998f777b",
      "folder.png": "c93ae0e103db0bcf0e2446dd93a3fb4445bfc0d0",
      "missing-dark.png": "3a2beabc97ee126509bdb012e99977a9bca3ad89",
      "missing-light.png": "7effc9f2ad96a7457a963e0adbe9b123790e2180",
      "web-dark.png": "64bed40018cd033f047685e3392490af1f4f1419",
      "web-light.png": "16925a5f94e0b72078752b9a140e8865628fa1ea",
    };
    for (const [name, expected] of Object.entries(artwork)) {
      const png = readFileSync(new URL(`../apps/core/assets/gpui-icons/${name}`, import.meta.url));
      expect(png.subarray(0, 8).toString("hex"), name).toBe("89504e470d0a1a0a");
      const gitHeader = Buffer.from(`blob ${png.length}\0`);
      expect(createHash("sha1").update(gitHeader).update(png).digest("hex"), name).toBe(expected);
    }
  });
});
