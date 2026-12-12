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
          apply({ ...state, popupGlassRect: [rect.left, rect.top, rect.width, rect.height].map(Math.round) });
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

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM_PATH
    ? { executablePath: process.env.CHROMIUM_PATH } : { channel: "msedge" });
  try {
    for (const factor of [1, 1.25, 1.5]) {
      const page = await browser.newPage({ viewport: { width: 1280, height: 480 }, deviceScaleFactor: factor });
      await exercise(page, factor);
      await page.close();
    }
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
