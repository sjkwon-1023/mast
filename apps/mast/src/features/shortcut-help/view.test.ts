// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { afterEach, describe, expect, it, vi } from "vitest";

import { keyAction, type KeySpec } from "../../shared/keys";
import { applyWindowsShellSettings } from "../../shared/windows-shell";
import { MAST_COMMANDS, SHORTCUT_HELP_ROWS, toggleShortcutHelp } from "./view";

// 표시 문자열 → 키 입력. " / " 로 별칭을 나누고, 수식키 기호를 읽고, `1–9` 범위와 화살표 글자 묶음을 풀어 쓴다.
const MODIFIERS: [string, "ctrl" | "alt" | "shift" | "meta"][] = [
  ["Ctrl+", "ctrl"],
  ["Alt+", "alt"],
  ["Shift+", "shift"],
  ["⌃", "ctrl"],
  ["⌥", "alt"],
  ["⇧", "shift"],
  ["⌘", "meta"],
];
const ARROWS: Record<string, string> = { "↑": "ArrowUp", "↓": "ArrowDown", "←": "ArrowLeft", "→": "ArrowRight" };

function expandKeys(part: string): string[] {
  const range = /^(\d)–(\d)$/.exec(part);
  if (range !== null) {
    const from = Number(range[1]);
    const to = Number(range[2]);
    return Array.from({ length: to - from + 1 }, (_, i) => String(from + i));
  }
  if (/^[↑↓←→ ]+$/.test(part)) return [...part].filter((ch) => ch !== " ").map((ch) => ARROWS[ch]);
  return [part === "Esc" ? "Escape" : part];
}

function combosOf(display: string): KeySpec[] {
  return display.split(" / ").flatMap((alias) => {
    const mods = { ctrl: false, alt: false, shift: false, meta: false };
    // `Fn+F2` 의 Fn 은 기능키 전환이라 수식키가 아니다 — keyAction 에는 `F2` 로 들어간다.
    let rest = alias.replace(/^Fn\+/, "");
    let stripped = true;
    while (stripped) {
      stripped = false;
      for (const [text, mod] of MODIFIERS) {
        if (rest.startsWith(text) && rest.length > text.length) {
          mods[mod] = true;
          rest = rest.slice(text.length);
          stripped = true;
        }
      }
    }
    return expandKeys(rest).map((key) => ({ key, ...mods, isComposing: false }));
  });
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

describe("shortcut help table ↔ keyAction", () => {
  it("sends every displayed Windows combination of a global row to its action", () => {
    for (const row of SHORTCUT_HELP_ROWS.filter((r) => r.type !== undefined)) {
      const specs = combosOf(row.windows);
      expect(specs.length, row.windows).toBeGreaterThan(0);
      for (const spec of specs) expect(keyAction(spec, false)?.type, row.windows).toBe(row.type);
    }
  });

  it("sends every displayed macOS combination of a global row to its action", () => {
    for (const row of SHORTCUT_HELP_ROWS.filter((r) => r.type !== undefined)) {
      const specs = combosOf(row.mac);
      expect(specs.length, row.mac).toBeGreaterThan(0);
      for (const spec of specs) expect(keyAction(spec, true)?.type, row.mac).toBe(row.type);
    }
  });

  it("keeps the terminal-owned guidance rows out of keyAction on both platforms", () => {
    for (const row of SHORTCUT_HELP_ROWS.filter((r) => r.type === undefined)) {
      for (const spec of combosOf(row.windows)) expect(keyAction(spec, false), row.windows).toBeNull();
      for (const spec of combosOf(row.mac)) expect(keyAction(spec, true), row.mac).toBeNull();
    }
  });
});

describe("mast commands ↔ the CLI usage text", () => {
  // 이 파일은 apps/mast/src/features/shortcut-help 에 있다 — 실행 cwd 가 아니라 파일 위치에서 경로를 잡는다.
  const here = dirname(fileURLToPath(import.meta.url));
  const wsl = readFileSync(resolve(here, "../../../src-tauri/src/provision.rs"), "utf8");
  const mac = readFileSync(resolve(here, "../../../../../scripts/macos/mast.py"), "utf8");
  // 시작·끝 표식 중 하나라도 없으면 null 을 돌려 테스트가 실패하게 한다. indexOf 의 -1 을 slice 에 넘기면 엉뚱한 범위가 잡혀 통과한다.
  function usageBlock(text: string, start: string, end: string): string | null {
    const from = text.indexOf(start);
    if (from === -1) return null;
    const to = text.indexOf(end, from + start.length);
    return to === -1 ? null : text.slice(from, to);
  }
  const wslUsage = usageBlock(wsl, "usage() {", "MAST_USAGE_EOF\n}");
  const macHelp = usageBlock(mac, 'HELP = """', '"""');

  it("finds the usage block in both CLIs", () => {
    expect(wslUsage).not.toBeNull();
    expect(macHelp).not.toBeNull();
    expect(wslUsage).toContain("mast ls");
    expect(macHelp).toContain("mast ls");
  });

  it("lists every command in the window as a usage line of both CLIs", () => {
    for (const command of MAST_COMMANDS) {
      // 사용법 뒤에 공백이나 줄 끝이 와야 맞는다 — `mast ls` 가 `mast lsx` 에 맞지 않게.
      const line = new RegExp(`^ {2}${escapeRegExp(command.usage)}(?= |$)`, "m");
      expect(wslUsage, command.usage).toMatch(line);
      expect(macHelp, command.usage).toMatch(line);
    }
  });
});

describe("shortcut help window", () => {
  const focusActivePane = vi.fn();
  const toggle = (): void => toggleShortcutHelp(focusActivePane);

  afterEach(() => {
    if (document.querySelector("dialog.shortcut-help") !== null) toggle();
    applyWindowsShellSettings({});
    document.body.innerHTML = "";
    focusActivePane.mockClear();
    vi.restoreAllMocks();
  });

  function helpDialog(): HTMLDialogElement {
    const dialog = document.querySelector<HTMLDialogElement>("dialog.shortcut-help");
    if (dialog === null) throw new Error("shortcut help is not open");
    return dialog;
  }

  function texts(selector: string): string[] {
    return [...document.querySelectorAll(selector)].map((el) => el.textContent ?? "");
  }

  it("opens on the first toggle and leaves no element or listener behind when toggled closed", () => {
    toggle();
    const dialog = helpDialog();
    expect(dialog.hasAttribute("open")).toBe(true);
    expect(dialog.getAttribute("aria-label")).toBe("Shortcuts and commands");
    expect(dialog.contains(document.activeElement)).toBe(true);

    toggle();
    expect(document.querySelectorAll("dialog").length).toBe(0);
    expect(document.querySelectorAll(".shortcut-help").length).toBe(0);
  });

  it("closes on Escape only while the window itself has focus", () => {
    toggle();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(document.querySelector("dialog.shortcut-help")).not.toBeNull();

    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    helpDialog().dispatchEvent(escape);
    expect(escape.defaultPrevented).toBe(true);
    expect(document.querySelector("dialog.shortcut-help")).toBeNull();
  });

  it("returns focus to the element that had it when the window was opened, if focus was inside", () => {
    const button = document.createElement("button");
    document.body.append(button);
    button.focus();
    toggle();
    expect(document.activeElement).not.toBe(button);

    toggle();
    expect(document.activeElement).toBe(button);
    expect(focusActivePane).not.toHaveBeenCalled();
  });

  it("leaves focus where the user put it when they clicked outside the window before closing", () => {
    const button = document.createElement("button");
    const terminal = document.createElement("div");
    terminal.tabIndex = 0;
    document.body.append(button, terminal);
    button.focus();
    toggle();
    terminal.focus();

    toggle();
    expect(document.activeElement).toBe(terminal);
    expect(focusActivePane).not.toHaveBeenCalled();
  });

  it("gives focus to the active pane when focus was on the page body before the window opened", () => {
    expect(document.activeElement).toBe(document.body);
    toggle();
    toggle();
    expect(focusActivePane).toHaveBeenCalledOnce();
  });

  it("gives focus to the active pane when the element that had focus left the page", () => {
    const button = document.createElement("button");
    document.body.append(button);
    button.focus();
    toggle();
    button.remove();

    expect(() => toggle()).not.toThrow();
    expect(document.activeElement).not.toBe(button);
    expect(focusActivePane).toHaveBeenCalledOnce();
    expect(document.querySelector("dialog.shortcut-help")).toBeNull();
  });

  it("gives focus to the active pane when the element that had focus is still on the page but can no longer take it", () => {
    const button = document.createElement("button");
    document.body.append(button);
    button.focus();
    toggle();
    button.disabled = true;

    toggle();
    expect(button.isConnected).toBe(true);
    expect(document.activeElement).not.toBe(button);
    expect(focusActivePane).toHaveBeenCalledOnce();
  });

  it("does not close or detach another open dialog such as the notepad drawer", () => {
    const drawer = document.createElement("dialog");
    drawer.className = "notepad-drawer";
    drawer.setAttribute("open", "");
    document.body.append(drawer);

    toggle();
    expect(drawer.hasAttribute("open")).toBe(true);
    expect(drawer.isConnected).toBe(true);

    toggle();
    expect(drawer.hasAttribute("open")).toBe(true);
    expect(drawer.isConnected).toBe(true);
  });

  it("sets open after the window is attached and clears it before the window leaves the page", () => {
    const observer = new MutationObserver(() => {});
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
    const isHelp = (node: Node): boolean => node instanceof Element && node.classList.contains("shortcut-help");
    const steps: string[] = [];
    // takeRecords 는 기록 순서대로 돌려준다. 각 기록을 읽을 때의 open 상태가 그 시점의 상태다.
    const collect = (): void => {
      for (const record of observer.takeRecords()) {
        if (record.type === "childList") {
          if ([...record.addedNodes].some(isHelp)) steps.push("attached");
          if ([...record.removedNodes].some(isHelp)) steps.push("detached");
        } else if (isHelp(record.target)) {
          steps.push((record.target as Element).hasAttribute("open") ? "open" : "closed");
        }
      }
    };
    try {
      toggle();
      collect();
      toggle();
      collect();
    } finally {
      observer.disconnect();
    }
    expect(steps).toEqual(["attached", "open", "closed", "detached"]);
  });

  it("shows the Windows notation with every command when mast runs in WSL", () => {
    toggle();
    const keys = texts(".shortcut-help-table kbd");
    expect(keys).toContain("Ctrl+Shift+B / Alt+Shift+B");
    expect(keys).toContain("Alt+Shift+/");
    expect(keys).not.toContain("⌘/");
    expect(keys).not.toContain("Fn+F2");
    expect(texts(".shortcut-help-table code")).toHaveLength(MAST_COMMANDS.length);
  });

  it("hides the folder tab and every command but mast update in PowerShell mode", () => {
    applyWindowsShellSettings({ windowsShell: "powershell" });
    toggle();
    const keys = texts(".shortcut-help-table kbd");
    expect(keys.some((key) => key.includes("Shift+B"))).toBe(false);
    expect(keys).toContain("Ctrl+Shift+T / Alt+Shift+T");
    expect(texts(".shortcut-help-table code")).toEqual(["mast update"]);
  });

  it("shows only the macOS notation on macOS", async () => {
    Object.defineProperty(navigator, "platform", { value: "MacIntel", configurable: true });
    let mac: typeof import("./view") | undefined;
    try {
      vi.resetModules();
      mac = await import("./view");
      mac.toggleShortcutHelp(focusActivePane);
      const keys = texts(".shortcut-help-table kbd");
      expect(keys).toContain("⌘⇧M");
      expect(keys).toContain("Fn+F2");
      expect(keys.some((key) => key.includes("Alt+Shift"))).toBe(false);
    } finally {
      // 창은 이 모듈 인스턴스가 열었으므로 여기서 닫는다. 실패해도 처음 읽은 모듈의 열림 상태가 꼬이지 않게.
      if (mac !== undefined && document.querySelector("dialog.shortcut-help") !== null) {
        mac.toggleShortcutHelp(focusActivePane);
      }
      delete (navigator as unknown as { platform?: string }).platform;
      vi.resetModules();
    }
  });
});
