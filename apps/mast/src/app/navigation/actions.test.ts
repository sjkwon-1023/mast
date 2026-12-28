// @vitest-environment happy-dom

import { afterEach, describe, expect, it, vi } from "vitest";
import snapshotJson from "../../../../../fixtures/stage10-snapshot.json";
import type { CommandOutput, StateSnapshot } from "../../shared/types";
import { handleNotificationClick, installNavKeys, revealTab, runNavAction } from "./actions";
import type { NavigationContext } from "./actions";
import {
  registerTerminalFontTarget,
  terminalViewOptions,
  unregisterTerminalFontTarget,
} from "../../features/terminal/settings";
import { viewerFontSize } from "../../features/viewers/viewer-font";
import { applyWindowsShellSettings } from "../../shared/windows-shell";

function context(snapshot: StateSnapshot | null = null): NavigationContext {
  return {
    getSnapshot: () => snapshot,
    paneRects: () => [],
    dispatchUI: vi.fn(async () => null),
    createWorkspaceHere: vi.fn(),
    renameWorkspace: vi.fn(),
    closeWorkspace: vi.fn(),
    toggleNotepad: vi.fn(),
    toggleShortcutHelp: vi.fn(),
    showNotice: vi.fn(),
  };
}

/** 모든 명령을 성공시키는 dispatch — null 은 실패라서 단계 중단 규칙을 보려면 기본 mock 을 쓴다. */
function succeeding(): NavigationContext["dispatchUI"] {
  return vi.fn(async (): Promise<CommandOutput | null> => ({ type: "done" }));
}

function fixture(): StateSnapshot {
  return structuredClone(snapshotJson) as unknown as StateSnapshot;
}

afterEach(() => vi.restoreAllMocks());

describe("최근 닫은 탭 복구", () => {
  it.each([false, true])("키 반복과 IME 조합은 복구하지 않는다 (mac=%s)", (mac) => {
    const host = context(fixture());
    const uninstall = installNavKeys(host, mac);
    const key = mac ? { key: "T", metaKey: true } : { key: "R", altKey: true };
    const send = (extra: KeyboardEventInit) => {
      const ev = new KeyboardEvent("keydown", { cancelable: true, ...key, shiftKey: true, ...extra });
      window.dispatchEvent(ev);
      return ev.defaultPrevented;
    };
    try {
      expect(send({ isComposing: true })).toBe(false);
      expect(send({ repeat: true })).toBe(true);
      expect(send({ ctrlKey: true, altKey: false, metaKey: false, key: "R" })).toBe(false);
      expect(host.dispatchUI).not.toHaveBeenCalled();
      expect(send({})).toBe(true);
      expect(host.dispatchUI).toHaveBeenCalledExactlyOnceWith({ type: "reopenClosedTab" });
    } finally {
      uninstall();
    }
  });
});

describe("navigation in PowerShell mode", () => {
  afterEach(() => applyWindowsShellSettings({ windowsShell: null }));

  it("passes the folder browser shortcut to the shell and keeps the other tab shortcuts", () => {
    applyWindowsShellSettings({ windowsShell: "powershell" });
    const host = context(structuredClone(snapshotJson) as unknown as StateSnapshot);
    const uninstall = installNavKeys(host, false);
    const terminal = document.createElement("div");
    document.body.append(terminal);
    try {
      const folder = new KeyboardEvent("keydown", {
        key: "B",
        ctrlKey: true,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(folder);
      expect(folder.defaultPrevented).toBe(false);
      expect(host.dispatchUI).not.toHaveBeenCalled();

      const tab = new KeyboardEvent("keydown", {
        key: "T",
        ctrlKey: true,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(tab);
      expect(tab.defaultPrevented).toBe(true);
      expect(host.dispatchUI).toHaveBeenCalledOnce();
    } finally {
      uninstall();
      terminal.remove();
    }
  });
});

describe("navigation wiring", () => {
  it("leaves shortcuts to the terminal after uninstall", () => {
    const host = context(fixture());
    const uninstall = installNavKeys(host, false);
    uninstall();
    const tab = new KeyboardEvent("keydown", { key: "T", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true });
    document.body.dispatchEvent(tab);
    expect(tab.defaultPrevented).toBe(false);
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("reads the latest snapshot for each key and uses the UI dispatch path", () => {
    const initial = structuredClone(snapshotJson) as unknown as StateSnapshot;
    let latest: StateSnapshot | null = initial;
    const host = context();
    host.getSnapshot = () => latest;
    runNavAction(host, { type: "closeTab" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith({ type: "closeTab", tab: 4 });
    latest = structuredClone(initial);
    latest.state.activeWorkspace = latest.state.workspaces[1].id;
    runNavAction(host, { type: "closeTab" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith({ type: "closeTab", tab: 14 });
    latest = null;
    runNavAction(host, { type: "closeTab" });
    expect(host.dispatchUI).toHaveBeenCalledTimes(2);
  });

  it("preserves terminal cwd for tab creation and splitting", () => {
    const host = context(structuredClone(snapshotJson) as unknown as StateSnapshot);
    runNavAction(host, { type: "newTab", kind: "terminal" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith({
      type: "createTab",
      pane: 2,
      tab: { type: "terminal", cwd: "/home/dev/code/mast" },
    });
    runNavAction(host, { type: "splitPane", direction: "horizontal" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith({
      type: "splitPane",
      pane: 2,
      direction: "horizontal",
      tab: { type: "terminal", cwd: "/home/dev/code/mast" },
    });
  });

  it("auto split follows the active pane's longer side", () => {
    const host = context(structuredClone(snapshotJson) as unknown as StateSnapshot);
    host.paneRects = () => [{ pane: 2, x: 0, y: 0, w: 1200, h: 700 }];
    runNavAction(host, { type: "splitPaneAuto" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith(expect.objectContaining({ direction: "horizontal" }));
    host.paneRects = () => [{ pane: 2, x: 0, y: 0, w: 600, h: 900 }];
    runNavAction(host, { type: "splitPaneAuto" });
    expect(host.dispatchUI).toHaveBeenLastCalledWith(expect.objectContaining({ direction: "vertical" }));
  });

  it("uses sidebar callbacks before a snapshot exists", () => {
    const host = context();
    runNavAction(host, { type: "newWorkspaceHere" });
    runNavAction(host, { type: "renameWorkspace" });
    runNavAction(host, { type: "closeWorkspace" });
    runNavAction(host, { type: "toggleNotepad" });
    expect(host.createWorkspaceHere).toHaveBeenCalledOnce();
    expect(host.renameWorkspace).toHaveBeenCalledOnce();
    expect(host.closeWorkspace).toHaveBeenCalledOnce();
    // 메모장 토글은 snapshot 이 없어도 키를 소비하고 뷰에 넘긴다.
    expect(host.toggleNotepad).toHaveBeenCalledOnce();
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("turns Ctrl+Shift+M and Cmd+Shift+M into a notepad toggle before a snapshot exists", () => {
    const platforms = [
      { mac: false, modifiers: [{ ctrlKey: true }, { altKey: true }] },
      { mac: true, modifiers: [{ metaKey: true }] },
    ];
    for (const { mac, modifiers } of platforms) {
      const host = context();
      const uninstall = installNavKeys(host, mac);
      const terminal = document.createElement("div");
      const received = vi.fn();
      terminal.addEventListener("keydown", received);
      document.body.append(terminal);
      try {
        for (const extra of modifiers) {
          const toggle = new KeyboardEvent("keydown", {
            key: "M",
            shiftKey: true,
            bubbles: true,
            cancelable: true,
            ...extra,
          });
          terminal.dispatchEvent(toggle);
          expect(toggle.defaultPrevented).toBe(true);
        }
        expect(host.toggleNotepad).toHaveBeenCalledTimes(modifiers.length);
        expect(received).not.toHaveBeenCalled();

        // 예약 키(Ctrl+Shift+C/V)는 그대로 통과한다.
        const copy = new KeyboardEvent("keydown", {
          key: "C",
          ctrlKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        });
        terminal.dispatchEvent(copy);
        expect(copy.defaultPrevented).toBe(false);
        expect(received).toHaveBeenCalledOnce();
      } finally {
        uninstall();
        terminal.remove();
      }
    }
  });

  it("consumes repeated notepad toggles without running the toggle", () => {
    const platforms = [
      { mac: false, key: "M", extra: { ctrlKey: true } },
      { mac: true, key: "m", extra: { metaKey: true } },
    ];
    for (const { mac, key, extra } of platforms) {
      const host = context();
      const uninstall = installNavKeys(host, mac);
      const terminal = document.createElement("div");
      const received = vi.fn();
      terminal.addEventListener("keydown", received);
      document.body.append(terminal);
      try {
        const repeat = new KeyboardEvent("keydown", {
          key,
          shiftKey: true,
          repeat: true,
          bubbles: true,
          cancelable: true,
          ...extra,
        });
        terminal.dispatchEvent(repeat);
        expect(repeat.defaultPrevented).toBe(true);
        expect(host.toggleNotepad).not.toHaveBeenCalled();
        expect(received).not.toHaveBeenCalled();

        const first = new KeyboardEvent("keydown", {
          key,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
          ...extra,
        });
        terminal.dispatchEvent(first);
        expect(first.defaultPrevented).toBe(true);
        expect(host.toggleNotepad).toHaveBeenCalledOnce();
      } finally {
        uninstall();
        terminal.remove();
      }
    }
  });

  it("turns Alt+Shift+/ and Cmd+/ into a shortcut help toggle and consumes repeats and unwired presses", () => {
    const platforms = [
      { mac: false, key: "/", modifier: { altKey: true, shiftKey: true } },
      { mac: true, key: "/", modifier: { metaKey: true } },
    ];
    for (const { mac, key, modifier } of platforms) {
      const host = context();
      const uninstall = installNavKeys(host, mac);
      const element = document.createElement("div");
      const received = vi.fn();
      element.addEventListener("keydown", received);
      document.body.append(element);
      try {
        const repeat = new KeyboardEvent("keydown", { key, repeat: true, bubbles: true, cancelable: true, ...modifier });
        element.dispatchEvent(repeat);
        expect(repeat.defaultPrevented).toBe(true);
        expect(host.toggleShortcutHelp).not.toHaveBeenCalled();

        const press = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifier });
        element.dispatchEvent(press);
        expect(press.defaultPrevented).toBe(true);
        expect(host.toggleShortcutHelp).toHaveBeenCalledOnce();
        expect(received).not.toHaveBeenCalled();

        // 토글이 연결되지 않아도 키는 소비한다.
        delete host.toggleShortcutHelp;
        const unwired = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifier });
        element.dispatchEvent(unwired);
        expect(unwired.defaultPrevented).toBe(true);
        expect(received).not.toHaveBeenCalled();
      } finally {
        uninstall();
        element.remove();
      }
    }
  });

  it("keeps repeating other navigation shortcuts", () => {
    const host = context(structuredClone(snapshotJson) as unknown as StateSnapshot);
    const uninstall = installNavKeys(host);
    const terminal = document.createElement("div");
    const received = vi.fn();
    terminal.addEventListener("keydown", received);
    document.body.append(terminal);
    try {
      for (let count = 0; count < 2; count += 1) {
        const repeat = new KeyboardEvent("keydown", {
          key: "W",
          ctrlKey: true,
          shiftKey: true,
          repeat: true,
          bubbles: true,
          cancelable: true,
        });
        terminal.dispatchEvent(repeat);
        expect(repeat.defaultPrevented).toBe(true);
      }
      expect(host.dispatchUI).toHaveBeenCalledTimes(2);
      expect(host.dispatchUI).toHaveBeenLastCalledWith({ type: "closeTab", tab: 4 });
      expect(received).not.toHaveBeenCalled();
    } finally {
      uninstall();
      terminal.remove();
    }
  });

  it("zooms both surfaces without a snapshot and notifies registered terminal surfaces", () => {
    const host = context();
    const surface = { setFontSize: vi.fn() };
    const terminalSize = terminalViewOptions().fontSize;
    const viewerSize = viewerFontSize();
    registerTerminalFontTarget(surface);
    try {
      runNavAction(host, { type: "zoom", delta: 1 });
      expect(terminalViewOptions().fontSize).toBe(terminalSize + 1);
      expect(viewerFontSize()).toBe(viewerSize + 1);
      expect(surface.setFontSize).toHaveBeenLastCalledWith(terminalSize + 1);
      runNavAction(host, { type: "zoomReset" });
      expect(terminalViewOptions().fontSize).toBe(terminalSize);
      expect(viewerFontSize()).toBe(viewerSize);
      expect(host.dispatchUI).not.toHaveBeenCalled();
    } finally {
      runNavAction(host, { type: "zoomReset" });
      unregisterTerminalFontTarget(surface);
    }
  });

  it("Shift 없는 Alt+방향키는 터미널로 흘려보내고 Alt+Shift+방향키는 pane 이동으로 소비한다", () => {
    // Alt+방향키 전달 회귀 — nav capture 가 plain Alt+방향키를 소비하면 Codex 등
    // TUI 의 Alt+Up 이 여기서 죽는다 (판정은 shared/keys.ts::keyAction).
    const host = context();
    const uninstall = installNavKeys(host);
    const terminal = document.createElement("div");
    const received = vi.fn();
    terminal.addEventListener("keydown", received);
    document.body.append(terminal);
    try {
      const plain = new KeyboardEvent("keydown", {
        key: "ArrowUp",
        altKey: true,
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(plain);
      expect(plain.defaultPrevented).toBe(false);
      expect(received).toHaveBeenCalledOnce();

      const move = new KeyboardEvent("keydown", {
        key: "ArrowUp",
        altKey: true,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(move);
      expect(move.defaultPrevented).toBe(true);
      expect(received).toHaveBeenCalledOnce(); // capture 에서 멈춰 터미널에 닿지 않는다
      expect(host.dispatchUI).not.toHaveBeenCalled(); // 스냅샷 없음 — 조용한 no-op
    } finally {
      uninstall();
      terminal.remove();
    }
  });

  it("consumes recognized keys before the terminal even when the target does not exist", () => {
    const host = context();
    const uninstall = installNavKeys(host);
    const terminal = document.createElement("div");
    const received = vi.fn();
    terminal.addEventListener("keydown", received);
    document.body.append(terminal);
    try {
      const recognized = new KeyboardEvent("keydown", {
        key: "9",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(recognized);
      expect(recognized.defaultPrevented).toBe(true);
      expect(received).not.toHaveBeenCalled();
      const ordinary = new KeyboardEvent("keydown", {
        key: "x",
        bubbles: true,
        cancelable: true,
      });
      terminal.dispatchEvent(ordinary);
      expect(ordinary.defaultPrevented).toBe(false);
      expect(received).toHaveBeenCalledOnce();
      expect(host.dispatchUI).not.toHaveBeenCalled();
    } finally {
      uninstall();
      terminal.remove();
    }
  });
});

describe("대기 목록, 최대화, 직전 탭", () => {
  it.each([false, true])("반복, IME, 터미널 키와 팝업 뒤의 탭 닫기를 구별한다 (mac=%s)", (mac) => {
    const host = {
      ...context(fixture()), toggleInbox: vi.fn(), togglePaneMaximize: vi.fn(() => true),
      lastUsedTab: vi.fn(() => 5), isInboxOpen: vi.fn(() => false),
    };
    const uninstall = installNavKeys(host, mac);
    const press = (key: string, extra: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent("keydown", {
        key, cancelable: true, shiftKey: true, metaKey: mac, altKey: !mac, ...extra,
      });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };
    try {
      for (const key of ["I", mac ? "Enter" : "Z", "L"]) {
        expect(press(key, { ctrlKey: true, altKey: false, metaKey: false })).toBe(false);
        expect(press(key, { isComposing: true })).toBe(false);
        expect(press(key, { repeat: true })).toBe(true);
        expect(press(key)).toBe(true);
      }
      expect(host.toggleInbox).toHaveBeenCalledOnce();
      expect(host.togglePaneMaximize).toHaveBeenCalledOnce();
      expect(host.lastUsedTab).toHaveBeenCalledOnce();
      expect(host.dispatchUI).toHaveBeenCalledWith({ type: "activateTab", tab: 5 });
      host.isInboxOpen.mockReturnValue(true);
      expect(press("w", { shiftKey: !mac })).toBe(true);
      expect(host.dispatchUI).toHaveBeenCalledOnce();
      expect(press("i")).toBe(true);
      expect(host.toggleInbox).toHaveBeenCalledTimes(2);
    } finally {
      uninstall();
    }
  });
});

describe("대기 탭 이동 (Alt+Shift+U)", () => {
  it("다른 워크스페이스·다른 pane 의 대기 탭이면 탭 활성화·pane 포커스·전환을 이 순서로 보낸다", async () => {
    const snapshot = fixture();
    const backend = snapshot.state.workspaces[1];
    const waiting = backend.panes["11"].tabs[1];
    backend.panes["12"] = {
      id: 12,
      activeTab: 17,
      tabs: [{ ...waiting, id: 17, agentStatus: "idle" }, { ...waiting, id: 16 }],
    };
    const host = { ...context(snapshot), dispatchUI: succeeding() };
    await revealTab(host, 16);
    expect(host.dispatchUI).toHaveBeenCalledTimes(3);
    expect(host.dispatchUI).toHaveBeenNthCalledWith(1, { type: "activateTab", tab: 16 });
    expect(host.dispatchUI).toHaveBeenNthCalledWith(2, { type: "focusPane", pane: 12 });
    expect(host.dispatchUI).toHaveBeenNthCalledWith(3, { type: "switchWorkspace", workspace: 10 });
  });

  it("같은 pane 의 배경 탭이면 탭 활성화만 보낸다", async () => {
    const host = { ...context(fixture()), dispatchUI: succeeding() };
    await revealTab(host, 5);
    expect(host.dispatchUI).toHaveBeenCalledOnce();
    expect(host.dispatchUI).toHaveBeenCalledWith({ type: "activateTab", tab: 5 });
  });

  it("한 단계가 실패하면(null) 뒤 명령은 보내지 않는다", async () => {
    const host = context(fixture());
    await revealTab(host, 15);
    expect(host.dispatchUI).toHaveBeenCalledOnce();
    expect(host.dispatchUI).toHaveBeenCalledWith({ type: "activateTab", tab: 15 });
  });

  it("스냅샷에 없는 탭 ID 로 부르면 아무 명령도 보내지 않는다", async () => {
    const host = context(fixture());
    await revealTab(host, 999);
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("대기 탭이 없으면 상태 줄 문구만 보이고 모델 명령은 보내지 않는다", () => {
    const snapshot = fixture();
    snapshot.state.workspaces[1].panes["11"].tabs[1].agentStatus = "idle";
    const host = context(snapshot);
    runNavAction(host, { type: "nextNeedsInputTab" });
    expect(host.showNotice).toHaveBeenCalledWith("No tabs need input");
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("현재 탭이 유일한 대기 탭이면 아무 일도 하지 않는다 — 안내도 띄우지 않는다", () => {
    const snapshot = fixture();
    snapshot.state.workspaces[1].panes["11"].tabs[1].agentStatus = "idle";
    snapshot.state.workspaces[0].panes["2"].tabs[0].agentStatus = "needsInput";
    const host = context(snapshot);
    runNavAction(host, { type: "nextNeedsInputTab" });
    expect(host.dispatchUI).not.toHaveBeenCalled();
    expect(host.showNotice).not.toHaveBeenCalled();
  });

  it("Alt+Shift+U 와 ⌘⇧U 는 대기 탭으로 이동하고, 반복 keydown 은 소비만 하고 다시 이동하지 않는다", async () => {
    const platforms = [
      { mac: false, modifier: { altKey: true } },
      { mac: true, modifier: { metaKey: true } },
    ];
    for (const { mac, modifier } of platforms) {
      const host = { ...context(fixture()), dispatchUI: succeeding() };
      const uninstall = installNavKeys(host, mac);
      const terminal = document.createElement("div");
      document.body.append(terminal);
      try {
        const repeat = new KeyboardEvent("keydown", {
          key: "U",
          shiftKey: true,
          repeat: true,
          bubbles: true,
          cancelable: true,
          ...modifier,
        });
        terminal.dispatchEvent(repeat);
        expect(repeat.defaultPrevented).toBe(true);
        expect(host.dispatchUI).not.toHaveBeenCalled();

        const press = new KeyboardEvent("keydown", {
          key: "U",
          shiftKey: true,
          bubbles: true,
          cancelable: true,
          ...modifier,
        });
        terminal.dispatchEvent(press);
        expect(press.defaultPrevented).toBe(true);
        // 단계는 앞 명령의 응답을 기다린 뒤 보낸다.
        await vi.waitFor(() => expect(host.dispatchUI).toHaveBeenCalledTimes(2));
        expect(host.dispatchUI).toHaveBeenNthCalledWith(1, { type: "activateTab", tab: 15 });
        expect(host.dispatchUI).toHaveBeenNthCalledWith(2, { type: "switchWorkspace", workspace: 10 });
      } finally {
        uninstall();
        terminal.remove();
      }
    }
  });
});

describe("터미널 찾기 (Alt+Shift+F · ⌘F)", () => {
  it("활성 pane 이 터미널이면 찾기 줄 토글을 한 번 부르고 안내는 띄우지 않는다", () => {
    const host = { ...context(fixture()), toggleTerminalSearch: vi.fn(() => true) };
    runNavAction(host, { type: "toggleTerminalSearch" });
    expect(host.toggleTerminalSearch).toHaveBeenCalledOnce();
    expect(host.showNotice).not.toHaveBeenCalled();
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("보이는 탭이 터미널이 아니면 찾기 줄 대신 상태 줄로 알린다", () => {
    const host = { ...context(fixture()), toggleTerminalSearch: vi.fn(() => false) };
    runNavAction(host, { type: "toggleTerminalSearch" });
    expect(host.showNotice).toHaveBeenCalledWith("Find works only in a running terminal tab");
    expect(host.dispatchUI).not.toHaveBeenCalled();
  });

  it("Alt+Shift+F 와 ⌘F 는 토글하고, 반복 keydown 은 소비만 한다. Ctrl+Shift+F 는 터미널로 흘린다", () => {
    const platforms = [
      { mac: false, key: "F", modifier: { altKey: true, shiftKey: true }, terminal: { ctrlKey: true, shiftKey: true } },
      { mac: true, key: "f", modifier: { metaKey: true }, terminal: { metaKey: true, shiftKey: true } },
    ];
    for (const { mac, key, modifier, terminal: passThrough } of platforms) {
      const host = { ...context(fixture()), toggleTerminalSearch: vi.fn(() => true) };
      const uninstall = installNavKeys(host, mac);
      const element = document.createElement("div");
      document.body.append(element);
      try {
        const repeat = new KeyboardEvent("keydown", { key, repeat: true, bubbles: true, cancelable: true, ...modifier });
        element.dispatchEvent(repeat);
        expect(repeat.defaultPrevented).toBe(true);
        expect(host.toggleTerminalSearch).not.toHaveBeenCalled();

        const press = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifier });
        element.dispatchEvent(press);
        expect(press.defaultPrevented).toBe(true);
        expect(host.toggleTerminalSearch).toHaveBeenCalledOnce();

        const other = new KeyboardEvent("keydown", { key: "F", bubbles: true, cancelable: true, ...passThrough });
        element.dispatchEvent(other);
        expect(other.defaultPrevented).toBe(false);
        expect(host.toggleTerminalSearch).toHaveBeenCalledOnce();
      } finally {
        uninstall();
        element.remove();
      }
    }
  });
});

describe("알림 클릭 (handleNotificationClick)", () => {
  afterEach(() => document.body.replaceChildren());

  function focusedKeepFocusInput(): HTMLInputElement {
    const input = document.createElement("input");
    input.dataset.keepFocus = "";
    document.body.append(input);
    input.focus();
    // 사전 조건 — 포커스가 실제로 잡혀야 뒤의 "포커스를 놓았다" 검사가 의미를 가진다.
    expect(document.activeElement).toBe(input);
    return input;
  }

  it("이미 보이는 탭이면 명령 없이 보호 입력의 포커스를 놓고 그 탭에 포커스를 요청한다", async () => {
    const input = focusedKeepFocusInput();
    const host = { ...context(fixture()), dispatchUI: succeeding() };
    const requestFocus = vi.fn();
    await handleNotificationClick(host, 4, requestFocus);
    expect(host.dispatchUI).not.toHaveBeenCalled();
    expect(document.activeElement).not.toBe(input);
    expect(requestFocus).toHaveBeenCalledOnce();
    expect(requestFocus).toHaveBeenCalledWith({ kind: "tab", tab: 4 });
  });

  it("다른 워크스페이스의 탭이면 명령을 순서대로 보내고 그 탭에 포커스를 요청한다", async () => {
    const input = focusedKeepFocusInput();
    const host = { ...context(fixture()), dispatchUI: succeeding() };
    const requestFocus = vi.fn();
    await handleNotificationClick(host, 15, requestFocus);
    expect(host.dispatchUI).toHaveBeenCalledTimes(2);
    expect(host.dispatchUI).toHaveBeenNthCalledWith(1, { type: "activateTab", tab: 15 });
    expect(host.dispatchUI).toHaveBeenNthCalledWith(2, { type: "switchWorkspace", workspace: 10 });
    expect(document.activeElement).not.toBe(input);
    expect(requestFocus).toHaveBeenCalledOnce();
    expect(requestFocus).toHaveBeenCalledWith({ kind: "tab", tab: 15 });
  });

  it("스냅샷에 없는 탭이면 아무것도 건드리지 않는다 — 명령·포커스 이동·포커스 요청 모두 없다", async () => {
    const input = focusedKeepFocusInput();
    const host = { ...context(fixture()), dispatchUI: succeeding() };
    const requestFocus = vi.fn();
    await handleNotificationClick(host, 999, requestFocus);
    expect(host.dispatchUI).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(input);
    expect(requestFocus).not.toHaveBeenCalled();
  });
});
