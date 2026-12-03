import { describe, expect, it } from "vitest";
import { keyAction, shortcutBadge, shortcutLabel, type KeySpec } from "./keys";
import { isCopySelectionKey, isImageOnlyPaste, isPasteKey } from "../features/terminal/interaction";

const key = (value: string, extra: Partial<KeySpec> = {}): KeySpec => ({
  key: value, ctrl: false, alt: false, shift: false, meta: false, isComposing: false, ...extra,
});
const event = (value: string, extra: Partial<KeyboardEvent> = {}): KeyboardEvent => ({
  key: value, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, isComposing: false, ...extra,
} as KeyboardEvent);

describe("native Mac shortcuts", () => {
  it("keeps Ctrl and Option editing combinations in the PTY", () => {
    for (const value of ["c", "d", "w", "n", "t", "a", "e", "1", "0", "-"]) {
      expect(keyAction(key(value, { ctrl: true }), true)).toBeNull();
      expect(keyAction(key(value, { alt: true }), true)).toBeNull();
    }
    expect(keyAction(key("Tab", { ctrl: true }), true)).toEqual({ type: "cycleTab", delta: 1 });
    expect(keyAction(key("Tab", { ctrl: true, shift: true }), true)).toEqual({ type: "cycleTab", delta: -1 });
  });
  it("separates tab close, workspace close, and native quit", () => {
    expect(keyAction(key("w", { meta: true }), true)).toEqual({ type: "closeTab" });
    expect(keyAction(key("W", { meta: true, shift: true }), true)).toEqual({ type: "closeWorkspace" });
    expect(keyAction(key("q", { meta: true }), true)).toBeNull();
    expect(shortcutLabel("closeTab", true)).toBe("⌘W");
    expect(shortcutLabel("closeWorkspace", true)).toBe("⌘⇧W");
    expect(shortcutBadge("newTerminalTab", true)).toBe("T");
    expect(shortcutLabel("closeTab", false)).toBe("Alt+Shift+W");
  });
  it("toggles the notepad on Cmd+Shift+M and leaves Cmd+M to window minimize", () => {
    expect(keyAction(key("m", { meta: true, shift: true }), true)).toEqual({ type: "toggleNotepad" });
    expect(keyAction(key("M", { meta: true, shift: true }), true)).toEqual({ type: "toggleNotepad" });
    expect(keyAction(key("m", { meta: true }), true)).toBeNull();
    expect(keyAction(key("m", { meta: true, alt: true, shift: true }), true)).toBeNull();
    // IME 조합 중에는 조합을 탈취하지 않는다 (반복 소비는 글루 몫).
    expect(keyAction(key("m", { meta: true, shift: true, isComposing: true }), true)).toBeNull();
    expect(shortcutLabel("toggleNotepad", true)).toBe("⌘⇧M");
    expect(shortcutBadge("toggleNotepad", true)).toBe("⇧M");
  });
  it("moves to the next waiting tab on Cmd+Shift+U and leaves Cmd+U and Ctrl+Shift+U to their owners", () => {
    expect(keyAction(key("U", { meta: true, shift: true }), true)).toEqual({ type: "nextNeedsInputTab" });
    expect(keyAction(key("u", { meta: true, shift: true }), true)).toEqual({ type: "nextNeedsInputTab" });
    expect(keyAction(key("u", { meta: true }), true)).toBeNull();
    expect(keyAction(key("U", { ctrl: true, shift: true }), true)).toBeNull();
    expect(keyAction(key("U", { meta: true, ctrl: true, shift: true }), true)).toBeNull();
    expect(keyAction(key("U", { meta: true, shift: true, isComposing: true }), true)).toBeNull();
  });
  it("opens the terminal search on Cmd+F and leaves Cmd+Shift+F, Ctrl+F and Option combinations to their owners", () => {
    expect(keyAction(key("f", { meta: true }), true)).toEqual({ type: "toggleTerminalSearch" });
    expect(keyAction(key("F", { meta: true }), true)).toEqual({ type: "toggleTerminalSearch" });
    expect(keyAction(key("F", { meta: true, shift: true }), true)).toBeNull();
    expect(keyAction(key("f", { ctrl: true }), true)).toBeNull();
    expect(keyAction(key("f", { meta: true, alt: true }), true)).toBeNull();
    expect(keyAction(key("f", { meta: true, isComposing: true }), true)).toBeNull();
  });
  it("opens the shortcut help on Cmd+/ and leaves Cmd+Shift+/, Ctrl+/ and Option combinations to their owners", () => {
    expect(keyAction(key("/", { meta: true }), true)).toEqual({ type: "toggleShortcutHelp" });
    expect(keyAction(key("?", { meta: true, shift: true }), true)).toBeNull();
    // 레이아웃에 따라 Shift 와 함께 `/` 키 값으로 오는 경우도 같다.
    expect(keyAction(key("/", { meta: true, shift: true }), true)).toBeNull();
    expect(keyAction(key("/", { ctrl: true }), true)).toBeNull();
    expect(keyAction(key("/", { meta: true, alt: true }), true)).toBeNull();
    expect(keyAction(key("/", { meta: true, isComposing: true }), true)).toBeNull();
  });
  it("maps the complete terminal/workspace/pane creation path", () => {
    for (const [value, extra, result] of [
      ["t", {}, { type: "newTab", kind: "terminal" }],
      ["B", { shift: true }, { type: "newTab", kind: "folderBrowser" }],
      ["n", {}, { type: "newWorkspaceHere" }],
      ["d", {}, { type: "splitPaneAuto" }],
      ["D", { shift: true }, { type: "splitPane", direction: "vertical" }],
      ["M", { shift: true }, { type: "toggleNotepad" }],
      ["{", { shift: true }, { type: "cycleWorkspace", delta: -1 }],
      ["}", { shift: true }, { type: "cycleWorkspace", delta: 1 }],
      ["9", {}, { type: "switchWorkspace", ordinal: 9 }],
      ["ArrowLeft", { alt: true }, { type: "focusPane", dir: "left" }],
      ["+", { shift: true }, { type: "zoom", delta: 1 }],
      ["-", {}, { type: "zoom", delta: -1 }],
      ["0", {}, { type: "zoomReset" }],
    ] as const) {
      expect(keyAction(key(value, { meta: true, ...extra }), true)).toEqual(result);
      expect(keyAction(key(value, { meta: true, ...extra, isComposing: true }), true)).toBeNull();
    }
  });
  it("does not steal copy/paste, reload, or modified unknown keys globally", () => {
    for (const value of ["c", "v", "r", "s", "x", "z"]) {
      expect(keyAction(key(value, { meta: true }), true)).toBeNull();
    }
    expect(keyAction(key("t", { meta: true, ctrl: true }), true)).toBeNull();
    expect(keyAction(key("t", { meta: true }), false)).toBeNull();
    expect(keyAction(key("T", { ctrl: true, shift: true }), false)).toEqual({ type: "newTab", kind: "terminal" });
  });
  it("always sends Ctrl+C to the terminal on Mac, even with a selection", () => {
    expect(isCopySelectionKey(event("c", { ctrlKey: true }), true, true)).toBe(false);
    expect(isCopySelectionKey(event("c", { metaKey: true }), true, true)).toBe(true);
    expect(isCopySelectionKey(event("c", { metaKey: true }), false, true)).toBe(false);
    expect(isCopySelectionKey(event("c", { ctrlKey: true }), true, false)).toBe(true);
    expect(isCopySelectionKey(event("c", { metaKey: true, isComposing: true }), true, true)).toBe(false);
  });
  it("leaves Cmd+V to the native paste on Mac and keeps the Windows paste keys", () => {
    expect(isPasteKey(event("v", { metaKey: true }), true)).toBe(false);
    expect(isPasteKey(event("v", { ctrlKey: true }), true)).toBe(false);
    expect(isPasteKey(event("v", { ctrlKey: true }), false)).toBe(true);
    expect(isPasteKey(event("Insert", { shiftKey: true }), false)).toBe(true);
    expect(isPasteKey(event("Insert", { shiftKey: true }), true)).toBe(false);
  });
  it("treats a paste with no text but an image as an image paste", () => {
    const data = (types: string[], text = "") => ({ types, getData: (t: string) => (t === "text/plain" ? text : "") });
    expect(isImageOnlyPaste(data(["image/png"]))).toBe(true);
    expect(isImageOnlyPaste(data(["Files", "image/png"]))).toBe(true);
    // Finder 에서 ⌘C 한 파일(이미지 데이터 없음)은 이미지 붙여넣기가 아니다.
    expect(isImageOnlyPaste(data(["Files"]))).toBe(false);
    expect(isImageOnlyPaste(data(["text/plain", "image/png"], "caption"))).toBe(false);
    expect(isImageOnlyPaste(data(["text/plain"], "hello"))).toBe(false);
    expect(isImageOnlyPaste(data([]))).toBe(false);
  });
});
