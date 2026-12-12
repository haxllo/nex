import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const source = readFileSync(new URL("../apps/core/assets/app.js", import.meta.url), "utf8");

function launcherFunction(name: string) {
  const start = source.indexOf(`  function ${name}(`);
  const end = source.indexOf("\n  }", start);
  if (start < 0 || end < 0) throw new Error(`Missing launcher function ${name}`);
  return source.slice(start, end + 4);
}

function harness(typed = "RE") {
  const input = {
    value: typed,
    selectionStart: typed.length,
    selectionEnd: typed.length,
    setRangeText(suffix: string, start: number, end: number, mode: string) {
      expect(mode).toBe("end");
      this.value = this.value.slice(0, start) + suffix + this.value.slice(end);
      this.selectionStart = this.selectionEnd = start + suffix.length;
    },
  };
  const globals = {
    input,
    document: { activeElement: input },
    inCommandMode: true,
    appLibrary: null as object | null,
    searchComposing: false,
    completion: "Restart",
    completionQuery: "@" + typed,
    queryEcho: typed,
    lastQuerySent: "@" + typed,
    debounce: 42,
    clearTimeout: vi.fn(),
    renderCompletion: vi.fn(),
    updateSearchIcon: vi.fn(),
    post: vi.fn(),
  };
  const functions = ["commandSuffix", "currentCommandSuffix", "postSearchImmediately", "tryCompleteCommand"];
  const keys = source.slice(
    source.indexOf("      // Only replace an empty or fully selected query."),
    source.indexOf('      if (e.key === "ArrowDown" ||'),
  );
  const script = functions.map(launcherFunction).join("\n") +
    "\n({ currentCommandSuffix, tryCompleteCommand, commandEntry: e => {" + keys + "}})";
  return { globals, ...runInNewContext(script, globals) };
}

describe("WebView launcher completion", () => {
  it("appends the suffix once, preserves typed casing and cancels the pending query", () => {
    const { globals, currentCommandSuffix, tryCompleteCommand } = harness();
    expect(currentCommandSuffix()).toBe("start");
    expect(tryCompleteCommand()).toBe(true);
    expect(tryCompleteCommand()).toBe(false);
    expect(globals.input.value).toBe("REstart");
    expect(globals.input.selectionStart).toBe(7);
    expect(globals.clearTimeout).toHaveBeenCalledWith(42);
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("query", "@REstart");
  });

  it("ignores old query snapshots, selections and composing input", () => {
    const { globals, currentCommandSuffix, tryCompleteCommand } = harness();
    globals.completionQuery = "@R";
    expect(currentCommandSuffix()).toBe("");
    globals.completionQuery = "@RE";
    globals.searchComposing = true;
    expect(tryCompleteCommand()).toBe(false);
    globals.searchComposing = false;
    globals.input.selectionStart = 0;
    expect(currentCommandSuffix()).toBe("");
    expect(globals.post).not.toHaveBeenCalled();
  });

  it("keeps command markers literal while filtering the app library", () => {
    const { globals, commandEntry } = harness("");
    globals.inCommandMode = false;
    globals.appLibrary = { index: 0, pages: 1, total: 3 };
    for (const key of ["@", ">"]) {
      const event = { key, preventDefault: vi.fn() };
      commandEntry(event);
      expect(event.preventDefault).not.toHaveBeenCalled();
    }
    expect(globals.post).not.toHaveBeenCalled();
  });

  it("leaves an interior @ alone and only enters command mode for a replacement", () => {
    const { globals, commandEntry } = harness("smtp");
    const event = { key: "@", preventDefault: vi.fn() };
    globals.inCommandMode = false;
    commandEntry(event);
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(globals.input.value).toBe("smtp");
    expect(globals.post).not.toHaveBeenCalled();

    globals.input.selectionStart = 0;
    commandEntry(event);
    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(globals.input.value).toBe("");
    expect(globals.post).toHaveBeenCalledExactlyOnceWith("query", "@");
  });
});
