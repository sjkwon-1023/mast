// 키보드 판정의 계약 테스트 (Ctrl+Shift 전역 단축키 포함) — 매핑 전수·
// IME 가드·경계 조건. DOM 무의존 (리스너 설치·preventDefault·dispatch 배선은
// app/main.ts 글루 소관).

import { describe, expect, it } from "vitest";

import {
  activeTerminalCwd,
  keyAction as platformKeyAction,
  nextTab,
  nextWorkspace,
  paneInDirection,
  currentFolderWorkspace,
  paneTerminalCwd,
  pathBasename,
  shortcutBadge as platformShortcutBadge,
  shortcutLabel as platformShortcutLabel,
  windowsPathBasename,
  workspaceAtOrdinal,
} from "./keys";
import type { KeySpec, PaneRect } from "./keys";
import type { Pane, Workspace } from "./types";

// 이 스위트는 모든 테스트 호스트에서 기존 Windows 키맵을 기술한다.
const keyAction = (key: KeySpec) => platformKeyAction(key, false);
const shortcutBadge = (id: Parameters<typeof platformShortcutBadge>[0]) => platformShortcutBadge(id, false);
const shortcutLabel = (id: Parameters<typeof platformShortcutLabel>[0]) => platformShortcutLabel(id, false);

function spec(over: Partial<KeySpec> & { key: string }): KeySpec {
  return { ctrl: false, alt: false, shift: false, isComposing: false, ...over };
}

/** 문자 단축키 전량 — 표시(shortcutLabel·shortcutBadge)와 판정의 정합 테스트가
 *  같은 목록을 본다 (키를 늘리면 여기 한 곳만 고친다). */
const SHORTCUT_IDS = [
  "closeTab",
  "newTerminalTab",
  "newFolderTab",
  "newWorkspace",
  "prevWorkspace",
  "nextWorkspace",
  "closeWorkspace",
  "toggleNotepad",
] as const;

describe("keyAction", () => {
  it("Ctrl/Alt+1~9 는 1-based 워크스페이스 ordinal 로 매핑된다", () => {
    for (let n = 1; n <= 9; n += 1) {
      for (const modifier of [{ ctrl: true }, { alt: true }]) {
        expect(keyAction(spec({ key: String(n), ...modifier }))).toEqual({
          type: "switchWorkspace",
          ordinal: n,
        });
      }
    }
  });

  it("Ctrl+Shift+방향키는 pane 이동이 아니라 터미널(편집기의 단어 선택) 몫이다", () => {
    for (const key of ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"]) {
      expect(keyAction(spec({ key, ctrl: true, shift: true }))).toBeNull();
    }
  });

  it.each(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"])("%s의 Alt·Ctrl 조합은 터미널 소유이며 pane 이동은 IME 중 가로채지 않는다", (key) => {
    for (const modifiers of [
      { alt: true }, { ctrl: true }, { shift: true },
      { ctrl: true, alt: true }, { ctrl: true, shift: true, alt: true },
      { ctrl: true, shift: true, isComposing: true },
    ]) {
      expect(keyAction(spec({ key, ...modifiers }))).toBeNull();
    }
  });

  it("Alt+Shift+방향키 4종도 같은 pane 이동이며, Shift 없는 Alt+방향키만 터미널 소유다", () => {
    // v0.3.30 이후 pane 이동은 Ctrl+Shift 계열이었다가 Alt+Shift 별칭이 붙었다.
    // plain Alt+방향키는 Codex 등 TUI 의 것이라 절대 매칭되면 안 된다.
    const dirs = [
      ["ArrowUp", "up"],
      ["ArrowDown", "down"],
      ["ArrowLeft", "left"],
      ["ArrowRight", "right"],
    ] as const;
    for (const [key, dir] of dirs) {
      expect(keyAction(spec({ key, alt: true, shift: true }))).toEqual({ type: "focusPane", dir });
      expect(keyAction(spec({ key, alt: true }))).toBeNull();
    }
  });

  it("Ctrl+Tab 은 다음 탭, Ctrl+Shift+Tab 은 이전 탭이다", () => {
    expect(keyAction(spec({ key: "Tab", ctrl: true }))).toEqual({ type: "cycleTab", delta: 1 });
    expect(keyAction(spec({ key: "Tab", ctrl: true, shift: true }))).toEqual({
      type: "cycleTab",
      delta: -1,
    });
  });

  it("IME 조합 중(isComposing)에는 어떤 이동 키도 가로채지 않는다", () => {
    expect(keyAction(spec({ key: "1", ctrl: true, isComposing: true }))).toBeNull();
    expect(keyAction(spec({ key: "Tab", ctrl: true, isComposing: true }))).toBeNull();
    expect(keyAction(spec({ key: "ArrowLeft", alt: true, isComposing: true }))).toBeNull();
  });

  it("목록 밖의 Ctrl+Shift+숫자는 null", () => {
    expect(keyAction(spec({ key: "1", ctrl: true, shift: true }))).toBeNull();
  });

  it("Ctrl+Shift+<문자> 9종은 각 전역 단축키로 매핑된다", () => {
    expect(keyAction(spec({ key: "W", ctrl: true, shift: true }))).toEqual({ type: "closeTab" });
    expect(keyAction(spec({ key: "T", ctrl: true, shift: true }))).toEqual({
      type: "newTab",
      kind: "terminal",
    });
    expect(keyAction(spec({ key: "B", ctrl: true, shift: true }))).toEqual({
      type: "newTab",
      kind: "folderBrowser",
    });
    // 방향 규약(features/workspace/split-layout.ts): "vertical" = 상/하, "horizontal" = 좌|우.
    expect(keyAction(spec({ key: "D", ctrl: true, shift: true }))).toEqual({
      type: "splitPane",
      direction: "vertical",
    });
    expect(keyAction(spec({ key: "E", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "N", ctrl: true, shift: true }))).toEqual({
      type: "newWorkspaceHere",
    });
    expect(keyAction(spec({ key: "[", ctrl: true, shift: true }))).toEqual({
      type: "cycleWorkspace",
      delta: -1,
    });
    expect(keyAction(spec({ key: "]", ctrl: true, shift: true }))).toEqual({
      type: "cycleWorkspace",
      delta: 1,
    });
    expect(keyAction(spec({ key: "Q", ctrl: true, shift: true }))).toEqual({
      type: "closeWorkspace",
    });
  });

  it("Alt+Shift 는 생성·닫기·워크스페이스 순환의 별칭이며 D는 자동 분할이다", () => {
    for (const key of ["W", "T", "B", "N", "Q", "[", "]", "M"]) {
      expect(keyAction(spec({ key, alt: true, shift: true }))).toEqual(
        keyAction(spec({ key, ctrl: true, shift: true })),
      );
    }
    expect(keyAction(spec({ key: "D", alt: true, shift: true }))).toEqual({ type: "splitPaneAuto" });
    expect(keyAction(spec({ key: "E", alt: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "{", alt: true, shift: true }))).toEqual({ type: "cycleWorkspace", delta: -1 });
    expect(keyAction(spec({ key: "}", alt: true, shift: true }))).toEqual({ type: "cycleWorkspace", delta: 1 });
  });

  it("Ctrl+Shift+[ / ] 는 shift 결과 문자({ })로 와도 같은 동작이다", () => {
    // 레이아웃에 따라 ev.key 가 shift 적용 문자로 온다 — 둘 다 받아야 한다.
    expect(keyAction(spec({ key: "{", ctrl: true, shift: true }))).toEqual({
      type: "cycleWorkspace",
      delta: -1,
    });
    expect(keyAction(spec({ key: "}", ctrl: true, shift: true }))).toEqual({
      type: "cycleWorkspace",
      delta: 1,
    });
  });

  it("F2(무수식)는 활성 워크스페이스 이름 변경이다 — 수식이 붙으면 매칭되지 않는다", () => {
    expect(keyAction(spec({ key: "F2" }))).toEqual({ type: "renameWorkspace" });
    expect(keyAction(spec({ key: "F2", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "F2", shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "F2", alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "F2", isComposing: true }))).toBeNull();
    // 다른 기능키는 전부 터미널 소유다 (F5 는 리로드로도 쓰지 않는다).
    expect(keyAction(spec({ key: "F1" }))).toBeNull();
    expect(keyAction(spec({ key: "F5" }))).toBeNull();
  });

  it("Ctrl+Shift+<문자> 매칭은 대소문자를 무시한다 — CapsLock·레이아웃 차이 흡수", () => {
    expect(keyAction(spec({ key: "w", ctrl: true, shift: true }))).toEqual({ type: "closeTab" });
    expect(keyAction(spec({ key: "n", ctrl: true, shift: true }))).toEqual({
      type: "newWorkspaceHere",
    });
    expect(keyAction(spec({ key: "q", ctrl: true, shift: true }))).toEqual({
      type: "closeWorkspace",
    });
  });

  it("메모장 토글은 Ctrl+Shift+M / Alt+Shift+M 이고 수식 없는 M·IME 는 통과한다", () => {
    expect(keyAction(spec({ key: "M", ctrl: true, shift: true }))).toEqual({
      type: "toggleNotepad",
    });
    expect(keyAction(spec({ key: "M", alt: true, shift: true }))).toEqual({
      type: "toggleNotepad",
    });
    // Ctrl/Alt 단독 M 은 셸·TUI 몫이다.
    expect(keyAction(spec({ key: "m", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "m", alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "m", shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "m" }))).toBeNull();
    // IME 조합 중에는 조합기 소유다.
    expect(keyAction(spec({ key: "M", ctrl: true, shift: true, isComposing: true }))).toBeNull();
  });

  it("대기 탭 이동은 Alt+Shift+U 뿐이다 — Ctrl+Shift+U·Ctrl+Alt+Shift+U·조합 중·plain Alt+U 는 터미널 몫", () => {
    expect(keyAction(spec({ key: "U", alt: true, shift: true }))).toEqual({ type: "nextNeedsInputTab" });
    expect(keyAction(spec({ key: "u", alt: true, shift: true }))).toEqual({ type: "nextNeedsInputTab" });
    expect(keyAction(spec({ key: "U", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "U", ctrl: true, alt: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "U", alt: true, shift: true, isComposing: true }))).toBeNull();
    expect(keyAction(spec({ key: "u", alt: true }))).toBeNull();
  });

  it("터미널 찾기는 Alt+Shift+F 뿐이다 — Ctrl+Shift+F·Ctrl+Alt+Shift+F·plain Alt+F·Ctrl+F·조합 중은 터미널 몫", () => {
    expect(keyAction(spec({ key: "F", alt: true, shift: true }))).toEqual({ type: "toggleTerminalSearch" });
    expect(keyAction(spec({ key: "f", alt: true, shift: true }))).toEqual({ type: "toggleTerminalSearch" });
    expect(keyAction(spec({ key: "F", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "F", ctrl: true, alt: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "F", alt: true, shift: true, isComposing: true }))).toBeNull();
    expect(keyAction(spec({ key: "f", alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "f", ctrl: true }))).toBeNull();
  });

  it("안내 창은 Alt+Shift+/ 뿐이다 — ? 는 같은 키의 Shift 결과, Ctrl+Shift+/·Ctrl+Alt+Shift+/·Alt+/·조합 중은 통과한다", () => {
    expect(keyAction(spec({ key: "/", alt: true, shift: true }))).toEqual({ type: "toggleShortcutHelp" });
    expect(keyAction(spec({ key: "?", alt: true, shift: true }))).toEqual({ type: "toggleShortcutHelp" });
    expect(keyAction(spec({ key: "/", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "/", ctrl: true, alt: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "/", alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "/", alt: true, shift: true, isComposing: true }))).toBeNull();
  });

  it("Ctrl+Shift+C / Ctrl+Shift+V 는 절대 매칭되지 않는다 — 복사·붙여넣기 관례", () => {
    expect(keyAction(spec({ key: "C", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "c", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "V", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "v", ctrl: true, shift: true }))).toBeNull();
  });

  it("Ctrl+Alt 혼합이나 Shift 없는 문자 조합은 매칭되지 않는다", () => {
    // plain Ctrl 조합은 셸 소유다 (Ctrl+W 단어 삭제·Ctrl+D EOF·Ctrl+Q 흐름 제어 XON).
    expect(keyAction(spec({ key: "w", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "d", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "q", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "W", ctrl: true, shift: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "W", shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "Q", ctrl: true, shift: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "Q", shift: true }))).toBeNull();
  });

  it("IME 조합 중에는 Ctrl+Shift+<문자>도 가로채지 않는다", () => {
    expect(keyAction(spec({ key: "W", ctrl: true, shift: true, isComposing: true }))).toBeNull();
    expect(keyAction(spec({ key: "N", ctrl: true, shift: true, isComposing: true }))).toBeNull();
  });

  it("줌 3키는 plain Ctrl 계열이다 — Ctrl+= / Ctrl+- / Ctrl+0", () => {
    expect(keyAction(spec({ key: "=", ctrl: true }))).toEqual({ type: "zoom", delta: 1 });
    expect(keyAction(spec({ key: "-", ctrl: true }))).toEqual({ type: "zoom", delta: -1 });
    expect(keyAction(spec({ key: "0", ctrl: true }))).toEqual({ type: "zoomReset" });
  });

  it("확대는 + 로 와도 같은 동작이다 — US 배열에서 + 는 Shift+= 로 온다", () => {
    expect(keyAction(spec({ key: "+", ctrl: true, shift: true }))).toEqual({
      type: "zoom",
      delta: 1,
    });
    // shift 없이 + 를 주는 레이아웃도 있으므로 그쪽도 받는다.
    expect(keyAction(spec({ key: "+", ctrl: true }))).toEqual({ type: "zoom", delta: 1 });
  });

  it("축소·리셋은 shift 변형을 받지 않는다 — Shift 결과 문자(_ 나 ))는 터미널 소유", () => {
    expect(keyAction(spec({ key: "-", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "_", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "0", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: ")", ctrl: true, shift: true }))).toBeNull();
  });

  it("줌 3키는 Ctrl 이 빠지거나 Alt 가 섞이면 매칭되지 않는다 — IME 조합 중도 마찬가지", () => {
    expect(keyAction(spec({ key: "=" }))).toBeNull();
    expect(keyAction(spec({ key: "-" }))).toBeNull();
    expect(keyAction(spec({ key: "0" }))).toBeNull();
    expect(keyAction(spec({ key: "=", ctrl: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "-", ctrl: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "0", ctrl: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "0", ctrl: true, isComposing: true }))).toBeNull();
  });

  it("Ctrl+0 은 워크스페이스 전환으로 새지 않는다 — ordinal 은 1~9 뿐이다", () => {
    expect(keyAction(spec({ key: "0", ctrl: true }))).toEqual({ type: "zoomReset" });
  });

  it("모디파이어가 어긋난 조합은 null — 맨 키·Ctrl+Alt 혼합·Alt+Ctrl 방향키", () => {
    expect(keyAction(spec({ key: "1" }))).toBeNull();
    expect(keyAction(spec({ key: "Tab" }))).toBeNull();
    expect(keyAction(spec({ key: "ArrowLeft" }))).toBeNull();
    expect(keyAction(spec({ key: "1", ctrl: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "Tab", ctrl: true, alt: true }))).toBeNull();
    expect(keyAction(spec({ key: "ArrowLeft", alt: true, ctrl: true }))).toBeNull();
  });

  // Ctrl+0 은 v0.3.4 부터 줌 리셋이다 (종전 "미배정" — 위 줌 블록 테스트가 잡는다).
  it("가로채기 목록 밖의 키는 null — Ctrl+Shift+R(리로드), Esc, 일반 문자", () => {
    expect(keyAction(spec({ key: "R", ctrl: true, shift: true }))).toBeNull();
    expect(keyAction(spec({ key: "Escape" }))).toBeNull();
    expect(keyAction(spec({ key: "c", ctrl: true }))).toBeNull();
    expect(keyAction(spec({ key: "a" }))).toBeNull();
  });
});

describe("shortcutLabel", () => {
  it("툴팁 라벨에는 Alt 단축키만 보인다", () => {
    expect(shortcutLabel("closeTab")).toBe("Alt+Shift+W");
    expect(shortcutLabel("newTerminalTab")).toBe("Alt+Shift+T");
    expect(shortcutLabel("newFolderTab")).toBe("Alt+Shift+B");
    expect(shortcutLabel("newWorkspace")).toBe("Alt+Shift+N");
    expect(shortcutLabel("closeWorkspace")).toBe("Alt+Shift+Q");
    expect(shortcutLabel("toggleNotepad")).toBe("Alt+Shift+M");
    // 문자가 아닌 키는 대문자 변환이 항등이다 — 표기가 그대로 나간다.
    expect(shortcutLabel("prevWorkspace")).toBe("Alt+Shift+[");
    expect(shortcutLabel("nextWorkspace")).toBe("Alt+Shift+]");
  });

  it("라벨이 가리키는 키를 실제로 누르면 keyAction 이 매칭된다 — 표시·판정 표류 방지", () => {
    for (const id of SHORTCUT_IDS) {
      const label = shortcutLabel(id);
      const key = label.slice("Alt+Shift+".length);
      expect(label.startsWith("Alt+Shift+")).toBe(true);
      expect(keyAction(spec({ key, alt: true, shift: true }))).not.toBeNull();
    }
  });

  it("라벨은 서로 겹치지 않는다 — 한 키에 두 동작이 붙지 않는다", () => {
    const labels = SHORTCUT_IDS.map((id) => shortcutLabel(id));
    expect(new Set(labels).size).toBe(labels.length);
  });
});

describe("shortcutBadge", () => {
  it("문자 명령 배지는 Shift 표시를 포함한다 — 실제 판정이 Shift 를 요구한다", () => {
    for (const id of SHORTCUT_IDS) {
      const badge = shortcutBadge(id);
      expect(badge.startsWith("⇧")).toBe(true);
      const key = badge.slice(1);
      // 배지의 키를 Shift 와 함께 눌러야 매칭되고, Shift 없이는 매칭되지 않는다 —
      // 배지가 약속하는 것과 판정이 정확히 같다.
      expect(keyAction(spec({ key, alt: true, shift: true }))).not.toBeNull();
      expect(keyAction(spec({ key, alt: true }))).toBeNull();
      // 표기 문자(대소문자)는 라벨과 같은 표에서 나온다.
      expect(shortcutLabel(id).endsWith(key)).toBe(true);
    }
  });
});

describe("workspaceAtOrdinal", () => {
  it("ordinal 은 사이드바 순서를 1-based 로 인덱싱한다", () => {
    expect(workspaceAtOrdinal([10, 20, 30], 1)).toBe(10);
    expect(workspaceAtOrdinal([10, 20, 30], 3)).toBe(30);
  });

  it("범위를 벗어난 ordinal 은 null — 조용한 no-op", () => {
    expect(workspaceAtOrdinal([10, 20, 30], 4)).toBeNull();
    expect(workspaceAtOrdinal([], 1)).toBeNull();
  });
});

describe("paneInDirection", () => {
  // 2x2 격자 — 좌상 1, 우상 2, 좌하 3, 우하 4 (각 100x100).
  const grid: PaneRect[] = [
    { pane: 1, x: 0, y: 0, w: 100, h: 100 },
    { pane: 2, x: 100, y: 0, w: 100, h: 100 },
    { pane: 3, x: 0, y: 100, w: 100, h: 100 },
    { pane: 4, x: 100, y: 100, w: 100, h: 100 },
  ];

  it("2x2 격자에서 4방향 인접 pane 을 고른다", () => {
    expect(paneInDirection(grid, 1, "right")).toBe(2);
    expect(paneInDirection(grid, 1, "down")).toBe(3);
    expect(paneInDirection(grid, 4, "left")).toBe(3);
    expect(paneInDirection(grid, 4, "up")).toBe(2);
  });

  it("방향 반평면에 후보가 없으면 null — 가장자리 pane·단일 pane", () => {
    expect(paneInDirection(grid, 2, "right")).toBeNull();
    expect(paneInDirection(grid, 1, "up")).toBeNull();
    const single: PaneRect[] = [{ pane: 7, x: 0, y: 0, w: 200, h: 200 }];
    expect(paneInDirection(single, 7, "left")).toBeNull();
    expect(paneInDirection(single, 7, "down")).toBeNull();
  });

  it("from 이 목록에 없으면 null", () => {
    expect(paneInDirection(grid, 99, "left")).toBeNull();
    expect(paneInDirection([], 1, "up")).toBeNull();
  });

  it("후보가 여럿이면 중심 유클리드 거리가 최소인 pane 을 고른다", () => {
    // from(중심 250,50) 왼쪽에 둘 — 먼 A(중심 50,50: 200) vs 가까운 B(중심
    // 150,110: 약 117). 배열 순서가 아니라 거리로 뽑혀야 한다.
    const rects: PaneRect[] = [
      { pane: 1, x: 200, y: 0, w: 100, h: 100 },
      { pane: 2, x: 0, y: 0, w: 100, h: 100 },
      { pane: 3, x: 100, y: 60, w: 100, h: 100 },
    ];
    expect(paneInDirection(rects, 1, "left")).toBe(3);
  });
});

describe("nextTab", () => {
  it("delta 방향으로 이웃 탭을 고르고 끝에서 순환한다", () => {
    expect(nextTab([11, 22, 33], 11, 1)).toBe(22);
    expect(nextTab([11, 22, 33], 33, 1)).toBe(11); // wrap
    expect(nextTab([11, 22, 33], 22, -1)).toBe(11);
    expect(nextTab([11, 22, 33], 11, -1)).toBe(33); // wrap
  });

  it("탭이 0~1개면 null — 순환할 이웃이 없다", () => {
    expect(nextTab([], null, 1)).toBeNull();
    expect(nextTab([11], 11, 1)).toBeNull();
    expect(nextTab([11], 11, -1)).toBeNull();
  });

  it("활성 탭이 없거나 목록에 없으면 null", () => {
    expect(nextTab([11, 22], null, 1)).toBeNull();
    expect(nextTab([11, 22], 99, 1)).toBeNull();
  });
});

describe("nextWorkspace", () => {
  it("사이드바 순서로 이웃 워크스페이스를 고르고 끝에서 순환한다", () => {
    expect(nextWorkspace([1, 2, 3], 1, 1)).toBe(2);
    expect(nextWorkspace([1, 2, 3], 3, 1)).toBe(1); // wrap
    expect(nextWorkspace([1, 2, 3], 2, -1)).toBe(1);
    expect(nextWorkspace([1, 2, 3], 1, -1)).toBe(3); // wrap
  });

  it("워크스페이스가 0~1개거나 활성이 목록에 없으면 null — 무변경 전환 방지", () => {
    expect(nextWorkspace([], null, 1)).toBeNull();
    expect(nextWorkspace([1], 1, 1)).toBeNull();
    expect(nextWorkspace([1, 2], null, 1)).toBeNull();
    expect(nextWorkspace([1, 2], 99, -1)).toBeNull();
  });
});

describe("activeTerminalCwd / pathBasename", () => {
  // Ctrl+Shift+N 의 경로 해석 재료.
  function ws(cwd: string | null, rootPath: string | null): Workspace {
    return {
      id: 1,
      name: "w",
      rootPath,
      distro: null,
      gitBranch: null,
      gitDirty: null,
      layout: { type: "leaf", pane: 1 },
      panes: {
        "1": {
          id: 1,
          tabs: [
            {
              id: 10,
              title: "t",
              kind: { type: "terminal", ptySession: 5, status: { type: "running" }, cwd },
              notification: "none",
              lastActivityMs: null,
              agentStatus: "idle",
              lastAgentMessage: null,
            },
          ],
          activeTab: 10,
        },
      },
      activePane: 1,
      viewerPane: null,
      agentStatus: "idle",
      lastAgentMessage: null,
    };
  }

  it("활성 터미널 탭의 cwd 를 우선하고, 없으면 rootPath 로 내려간다", () => {
    expect(activeTerminalCwd(ws("/home/dev/proj", "/home/dev"))).toBe("/home/dev/proj");
    expect(activeTerminalCwd(ws(null, "/home/dev"))).toBe("/home/dev");
    expect(activeTerminalCwd(ws(null, null))).toBeNull();
  });

  // 새 탭·분할의 cwd 재료 — null 은 코어의 rootPath 기본값에 맡긴다는 뜻이다.
  it("paneTerminalCwd 는 표시 탭이 터미널일 때만 cwd 를 주고, 뷰어·빈 pane·cwd 미기록은 null", () => {
    expect(paneTerminalCwd(ws("/home/dev/proj", "/home/dev").panes["1"])).toBe("/home/dev/proj");
    expect(paneTerminalCwd(ws(null, "/home/dev").panes["1"])).toBeNull();
    expect(paneTerminalCwd(undefined)).toBeNull();

    const viewerShown: Pane = {
      id: 1,
      tabs: [
        {
          id: 10,
          title: "t",
          kind: { type: "folderBrowser", path: "/home/dev/proj" },
          notification: "none",
          lastActivityMs: null,
          agentStatus: "idle",
          lastAgentMessage: null,
        },
      ],
      activeTab: 10,
    };
    expect(paneTerminalCwd(viewerShown)).toBeNull();
    expect(paneTerminalCwd({ id: 1, tabs: [], activeTab: null })).toBeNull();
  });

  it("pathBasename 은 마지막 세그먼트를, 루트는 그대로 돌려준다", () => {
    expect(pathBasename("/home/dev/proj")).toBe("proj");
    expect(pathBasename("/home/dev/proj/")).toBe("proj");
    expect(pathBasename("/")).toBe("/");
  });
});

describe("PowerShell 모드의 경로 이름과 현재 폴더 워크스페이스", () => {
  it("windowsPathBasename 은 \\ 와 / 를 구분자로 보고, 드라이브 루트는 드라이브 문자다", () => {
    expect(windowsPathBasename("C:\\Users\\me\\proj")).toBe("proj");
    expect(windowsPathBasename("C:\\Users\\me\\proj\\")).toBe("proj");
    expect(windowsPathBasename("C:/mixed/dir")).toBe("dir");
    expect(windowsPathBasename("D:\\")).toBe("D:");
  });

  it("WSL 의 pathBasename 은 \\ 를 파일 이름 글자로 그대로 둔다", () => {
    expect(pathBasename("/home/dev/a\\b")).toBe("a\\b");
  });

  it("WSL 현재 폴더 워크스페이스는 /mnt 를 거부하고 배포판을 싣는다", () => {
    const wsl = { mac: false, powershell: false };
    expect(currentFolderWorkspace("/mnt/c/x", "Ubuntu", wsl)).toEqual({
      error: expect.stringContaining("cannot create a workspace under /mnt"),
    });
    expect(currentFolderWorkspace("/home/u/proj", "Ubuntu", wsl)).toEqual({
      name: "proj",
      rootPath: "/home/u/proj",
      distro: "Ubuntu",
    });
  });

  it("PowerShell 모드는 /mnt 검사를 하지 않고 드라이브 경로를 그대로 쓰며 distro 를 null 로 둔다", () => {
    const ps = { mac: false, powershell: true };
    expect(currentFolderWorkspace("C:\\Users\\me\\proj", null, ps)).toEqual({
      name: "proj",
      rootPath: "C:\\Users\\me\\proj",
      distro: null,
    });
    // /mnt 검사는 이 모드에 없다: /mnt/c 는 /mnt 거부 문구 대신 드라이브 규칙으로 거부된다.
    expect(currentFolderWorkspace("/mnt/c", null, ps)).toEqual({
      error: expect.stringContaining("needs a folder on a drive letter"),
    });
  });

  it("PowerShell 모드는 드라이브 문자가 없는 폴더를 영어 오류로 거부한다", () => {
    const ps = { mac: false, powershell: true };
    for (const cwd of ["/home/u/proj", "\\\\server\\share\\proj", "C:proj", "\\proj"]) {
      expect(currentFolderWorkspace(cwd, null, ps)).toEqual({
        error: `PowerShell mode needs a folder on a drive letter; map the network folder to a drive first: ${cwd}`,
      });
    }
    expect(currentFolderWorkspace("z:\\lower", null, ps)).toEqual({
      name: "lower",
      rootPath: "z:\\lower",
      distro: null,
    });
  });

  it("macOS 는 /mnt 검사를 하지 않고 distro 를 null 로 둔다 (기존 동작)", () => {
    const mac = { mac: true, powershell: false };
    expect(currentFolderWorkspace("/mnt/x", "Ubuntu", mac)).toEqual({
      name: "x",
      rootPath: "/mnt/x",
      distro: null,
    });
  });
});


describe("Alt+Shift pane navigation", () => {
  it.each([['ArrowUp', 'up'], ['ArrowDown', 'down'], ['ArrowLeft', 'left'], ['ArrowRight', 'right']])('%s focuses the adjacent pane', (key, dir) => {
    expect(keyAction(spec({ key, alt: true, shift: true }))).toEqual({ type: 'focusPane', dir });
    expect(keyAction(spec({ key, alt: true, shift: true, isComposing: true }))).toBeNull();
  });
});
