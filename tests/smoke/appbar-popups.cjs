// Optional real-page smoke test. Reads local assets/synthetic state only.
// PLAYWRIGHT_MODULE: path to playwright-core (or playwright); CHROMIUM_PATH: browser executable.
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright-core");
const { strict: assert } = require("node:assert");
const { resolve } = require("node:path");
const { pathToFileURL } = require("node:url");

async function exercise(page, factor) {
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(pathToFileURL(resolve(__dirname, "../../apps/core/assets/bar.html")).href);
  const visits = await page.evaluate(() => {
    const check = (condition, message) => { if (!condition) throw Error(message); };
    const root = document.documentElement;
    const byId = id => document.getElementById(id);
    const routes = ["bar-menu", "bar-network", "bar-bluetooth", "bar-sound", "bar-cc", "bar-clock-button"];
    const menu = [
      { id: "settings", label: "Nex settings" },
      { id: "game-mode", label: "Game Mode: Off", checked: false },
    ];
    const fixture = { menuRoom: 320, menu, status: {
      network: true, networks: [{ name: "Wired", kind: "ethernet", connected: true }],
      radios: [{ kind: "wifi", on: true, name: "Wi-Fi" }], brightness: null, audio: { percent: 45 },
      appVolumes: [], outputDevices: [{ id: "fake", name: "Test speakers", active: true }],
    } };
    const apply = state => window.NexBar.receive(root, { t: "barState", v: { ...fixture, ...state } });
    const open = id => {
      check(window.__NEX_BAR_TOGGLE_POPUP__(id), "Could not open " + id);
      return document.querySelector(byId(id).dataset.barOpen);
    };
    const close = () => window.__NEX_BAR_CLOSE_POPUP__();
    const slider = byId("bar-cc-brightness");
    const note = byId("bar-brightness-unavailable");
    let visits = 0;
    root.dataset.popupOnly = "true";
    for (const [material, theme] of [["opaque", "light"], ["opaque", "dark"], ["acrylic", "dark"], ["glass", "light"]]) {
      const state = { material, theme, popupTheme: theme, native: true, popupAcrylic: material === "acrylic" };
      apply(state);
      for (const route of routes) {
        const starting = document.activeElement;
        const panel = open(route);
        check(!panel.hidden && document.activeElement === starting, route + ": native open moved focus");
        const title = panel.querySelector(".bar-popup-title");
        check(title && title.textContent.trim(), route + ": no title");
        const rect = panel.getBoundingClientRect();
        check(rect.left >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight && rect.width >= 200,
          route + ": out-of-bounds panel");
        check(panel.scrollWidth <= panel.clientWidth, route + ": horizontal overflow");
        if (route === "bar-cc") check(slider.hidden && !note.hidden, "null brightness showed a slider");
        if (material === "glass") {
          const background = () => getComputedStyle(panel).backgroundColor;
          const transparent = "rgba(0, 0, 0, 0)";
          check(background() !== transparent, route + ": glass cleared before a matching receipt");
          apply({ ...state, popupGlassRect: [rect.left, rect.top, rect.width, rect.height].map(n => Math.round(n * 64)) });
          check(background() === transparent, route + ": matching receipt ignored");
        }
        close();
        check(panel.hidden, route + ": did not close");
        visits++;
      }
    }

    root.dataset.popupOnly = "false";
    apply({ material: "opaque", popupTheme: "light" });
    const trigger = byId("bar-menu");
    trigger.click();
    const key = k => document.activeElement.dispatchEvent(
      new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true }));
    check(document.activeElement.dataset.barMenuRow === "settings", "first command focus");
    key("End");
    check(document.activeElement.dataset.barMenuRow === "game-mode", "End focus");
    apply({ menu: [menu[0], { ...menu[1], label: "Game Mode: On", checked: true }] });
    check(document.activeElement.getAttribute("aria-checked") === "true", "lost focus after refresh");
    key("ArrowDown");
    check(document.activeElement.dataset.barMenuRow === "settings", "did not wrap");
    key("Escape");
    check(document.activeElement === trigger, "Escape did not return focus");

    apply({ status: {}, material: "opaque" });
    open("bar-cc");
    check(slider.hidden && !note.hidden, "missing brightness showed a slider");
    apply({ status: { brightness: 0 }, material: "opaque" });
    check(!slider.hidden && note.hidden && slider.value === "0", "zero reading treated as missing");
    close();
    return visits;
  });
  assert.deepEqual(errors, []);
  console.log(factor * 100 + "%: " + visits + " popup/theme cases; focus, unavailable brightness and receipts passed");
}

// Compare the transparent PNG from the real page with the mathematical corner
// envelope. A screenshot of Chromium alone cannot test the installed HWND; the
// paired Rust test reads its actual region on a disposable Windows HWND.
async function inspectInk(page, factor) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  for (const route of ["bar-menu", "bar-network", "bar-bluetooth", "bar-sound", "bar-cc", "bar-clock-button"]) {
    const rect = await page.evaluate(route => {
      document.documentElement.dataset.popupOnly = "true";
      window.NexBar.receive(document.documentElement, { t: "barState", v: {
        native: true, material: "opaque", popupTheme: "light", status: {},
        menu: [{ id: "settings", label: "Nex settings" }],
      } });
      window.__NEX_BAR_TOGGLE_POPUP__(route);
      return document.querySelector(document.getElementById(route).dataset.barOpen).getBoundingClientRect().toJSON();
    }, route);
    const png = await page.screenshot({ omitBackground: true });
    const corners = await page.evaluate(async ({ b64, rect, factor }) => {
      const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0));
      const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
      const ctx = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
      ctx.drawImage(bitmap, 0, 0);
      const [l,t,r,b] = [rect.left,rect.top,rect.right,rect.bottom].map(n => n * factor);
      const rad = 12 * factor;
      return [0,1,2,3].map(i => {
        const size = Math.ceil(rad) + 3;
        const x0 = i % 2 ? Math.ceil(r) - size + 1 : Math.floor(l) - 1;
        const y0 = i >= 2 ? Math.ceil(b) - size + 1 : Math.floor(t) - 1;
        const { data } = ctx.getImageData(x0, y0, size, size);
        let lost = 0, blended = 0;
        for (let y = y0; y < y0 + size; y++) for (let x = x0; x < x0 + size; x++) {
          const alpha = data[((y - y0) * size + x - x0) * 4 + 3];
          const dx = Math.max(l + rad - x - 1, x - (r - rad), 0);
          const dy = Math.max(t + rad - y - 1, y - (b - rad), 0);
          const owned = x + 1 > l && x < r && y + 1 > t && y < b && dx*dx + dy*dy < rad*rad;
          if (!owned) lost = Math.max(lost, alpha);
          else if (alpha > 1 && alpha < 254) blended++;
        }
        return { lost, blended };
      });
    }, { b64: png.toString("base64"), rect, factor });
    for (const { lost, blended } of corners) {
      // Skia can leave one quantization step (1/255 alpha) beyond the exact arc.
      assert.ok(lost <= 2 && blended >= 5, route + "@" + factor + ": " + JSON.stringify(corners));
    }
    await page.evaluate(() => window.__NEX_BAR_CLOSE_POPUP__());
  }
  console.log(factor * 100 + "%: all four rendered White corners on all six dropdowns passed");
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM_PATH
    ? { executablePath: process.env.CHROMIUM_PATH } : { channel: "msedge" });
  try {
    for (const factor of [1, 1.25, 1.5]) {
      const page = await browser.newPage({ viewport: { width: 1280, height: 480 }, deviceScaleFactor: factor });
      await exercise(page, factor);
      await inspectInk(page, factor);
      await page.close();
    }
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
