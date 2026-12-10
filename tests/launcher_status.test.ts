import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");

type Row = { role: string; title?: string };

function harness(rows: Row[], status = "") {
  const classes = () => new Set<string>();
  const rootClasses = classes();
  const bodyClasses = classes();
  const noticeClasses = classes();
  const classList = (state: Set<string>) => ({
    toggle(name: string, present: boolean) {
      if (present) state.add(name);
      else state.delete(name);
    },
  });
  const statusEl = { textContent: "", dataset: { text: status }, classList: classList(noticeClasses) };
  const context = runInNewContext(
    source.slice(source.indexOf("  function isResultRow("), source.indexOf("  function render() {"))
      + "\n({ launcherStatus, showContentReady });",
    {
      rows,
      statusEl,
      bodyEl: { classList: classList(bodyClasses) },
      document: { documentElement: { classList: classList(rootClasses) } },
    },
  );
  return {
    ...context,
    statusEl,
    rootClasses,
    bodyClasses,
    noticeClasses,
  };
}

describe("launcher notices and empty states", () => {
  it("reaches bare mode when no rows or notice exist, even with a heading", () => {
    const view = harness([{ role: "header", title: "Files" }]);
    expect(view.launcherStatus(0)).toBe(false);
    expect(view.rootClasses.has("bare")).toBe(true);
    expect(view.noticeClasses.has("hidden")).toBe(true);
  });

  it("makes a host-only failure visible and collapses when it clears", () => {
    const view = harness([]);
    view.launcherStatus(0);
    view.statusEl.dataset.text = " Failed to open the file ";
    view.launcherStatus(0);
    expect(view.statusEl.textContent).toBe("Failed to open the file");
    expect(view.rootClasses.has("bare")).toBe(false);
    expect(view.bodyClasses.has("status-only")).toBe(true);
    view.statusEl.dataset.text = "";
    view.launcherStatus(0);
    expect(view.rootClasses.has("bare")).toBe(true);
  });

  it("keeps a new explicit status ahead of an old host notice and deduplicates rows", () => {
    const indexing = { role: "status", title: "Indexing…" };
    const view = harness([indexing, indexing], "Old notice");
    view.launcherStatus(0);
    expect(view.statusEl.textContent).toBe("Indexing…");
  });

  it("distinguishes a filter without matches from having no result list", () => {
    const view = harness([{ role: "item", title: "Notepad" }], "Old notice");
    expect(view.launcherStatus(0)).toBe(true);
    expect(view.statusEl.textContent).toBe("Nothing in this tab");
    expect(view.bodyClasses.has("empty-tab")).toBe(true);
    expect(view.rootClasses.has("bare")).toBe(false);
    view.launcherStatus(1);
    expect(view.noticeClasses.has("hidden")).toBe(true);
  });

  it("releases a deferred show when an empty feed settles or an actionable notice arrives", () => {
    const waiting = harness([]);
    expect(waiting.showContentReady({ query: "", contentPending: true })).toBe(false);
    expect(waiting.showContentReady({ query: "", contentPending: false })).toBe(true);
    expect(waiting.showContentReady({ query: "loading results", contentPending: false })).toBe(false);
    waiting.statusEl.dataset.text = "Couldn't load the feed";
    expect(waiting.showContentReady({ query: "", contentPending: true })).toBe(true);
  });
});
