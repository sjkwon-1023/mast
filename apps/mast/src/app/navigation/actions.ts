import {
  activeWorkspace,
  keyAction,
  nextTab,
  nextWorkspace,
  paneInDirection,
  paneTerminalCwd,
  workspaceAtOrdinal,
} from "../../shared/keys";
import type { KeyAction, PaneRect } from "../../shared/keys";
import { IS_MAC } from "../../shared/platform";
import { isPowerShellMode } from "../../shared/windows-shell";
import { logSwallowedShortcut } from "../../infrastructure/logging";
import { adjustFontSize, resetFontSize } from "../../features/terminal/settings";
import { adjustViewerFontSize, resetViewerFontSize } from "../../features/viewers/viewer-font";
import { findNextNeedsInputTab } from "../../features/notifications/needs-input";
import type { Command, CommandOutput, Pane, StateSnapshot, TabId, Workspace } from "../../shared/types";
import type { FocusRequest } from "../../features/workspace/workspace-view";

export interface NavigationContext {
  getSnapshot(): StateSnapshot | null;
  paneRects(): PaneRect[];
  dispatchUI(command: Command): Promise<CommandOutput | null>;
  createWorkspaceHere(): void;
  renameWorkspace(): void;
  closeWorkspace(): void;
  /** 메모장 서랍 토글 — snapshot 이 없어도 키를 소비하고 호출된다.
   *  생략하면 키만 소비하고 동작하지 않는다 (메모장을 배선하지 않은 테스트·부트 경로). */
  toggleNotepad?(): void;
  /** 상태 줄에 잠깐 보였다 사라지는 안내(`flashInfo`). 모델은 바꾸지 않는다.
   *  생략하면 안내를 버린다 — 상태 줄이 없는 키 배선 테스트 경로. */
  showNotice?(text: string): void;
  /** 활성 pane 에 보이는 살아 있는 터미널의 찾기 줄을 연다·닫는다. 대상이 터미널이 아니면 false
   *  (안내 문구는 여기서 상태 줄로 보낸다). 생략하면 터미널이 없는 것으로 본다. */
  toggleTerminalSearch?(): boolean;
  /** 단축키 안내 창 토글 — 스냅샷이 없어도 키를 소비하고 호출된다. 생략하면 키만 소비한다. */
  toggleShortcutHelp?(): void;
  toggleInbox?(): void;
  isInboxOpen?(): boolean;
  togglePaneMaximize?(): boolean;
  lastUsedTab?(): TabId | null;
}

/** 반복 keydown 은 실행하지 않고 소비만 하는 동작 — 토글 키와 대기 탭 이동이다.
 *  누른 채 있을 때 서랍·창이 흔들리거나 탭이 여러 개 넘어가는 것을 막는다. */
const REPEAT_CONSUMED: ReadonlySet<KeyAction["type"]> = new Set([
  "reopenClosedTab",
  "toggleNotepad",
  "toggleShortcutHelp",
  "toggleTerminalSearch",
  "nextNeedsInputTab",
  "toggleInbox",
  "togglePaneMaximize",
  "lastUsedTab",
]);

// 가로채기 목록의 키는 대상이 없어도 소비한다. capture로 xterm보다 먼저 처리한다.
export function installNavKeys(context: NavigationContext, mac = IS_MAC): () => void {
  const controller = new AbortController();
  window.addEventListener(
    "keydown",
    (ev) => {
      const action = keyAction({
        key: ev.key,
        ctrl: ev.ctrlKey,
        meta: ev.metaKey,
        alt: ev.altKey,
        shift: ev.shiftKey,
        isComposing: ev.isComposing,
      }, mac);
      if (action === null) {
        if (ev.isComposing && (ev.ctrlKey || ev.altKey)) logSwallowedShortcut(ev);
        return;
      }
      // PowerShell 모드에는 폴더 브라우저가 없다. 키를 소비하지 않고 셸로 그대로 흘려보낸다.
      if (action.type === "newTab" && action.kind === "folderBrowser" && isPowerShellMode()) return;
      ev.preventDefault();
      ev.stopPropagation();
      if (ev.repeat && REPEAT_CONSUMED.has(action.type)) return;
      if (action.type !== "toggleInbox" && context.isInboxOpen?.()) return;
      if (ev.target instanceof Element && ev.target.closest("dialog[data-block-navigation]")) return;
      runNavAction(context, action);
    },
    { capture: true, signal: controller.signal },
  );
  return () => controller.abort();
}

// 매 입력마다 최신 스냅샷을 읽고, 실제 명령은 UI의 오류 표시·포커스 보상 경로를 탄다.
export function runNavAction(context: NavigationContext, action: KeyAction): void {
  if (action.type === "toggleInbox") {
    context.toggleInbox?.();
    return;
  }
  // 메모장 토글은 snapshot 유무와 무관하게 키를 소비한다 — 범위 확정은 뷰가 한다.
  if (action.type === "toggleNotepad") {
    context.toggleNotepad?.();
    return;
  }
  if (action.type === "toggleShortcutHelp") {
    context.toggleShortcutHelp?.();
    return;
  }
  // 생성·사이드바 동작·전체 줌은 스냅샷이 없어도 처리한다.
  if (action.type === "reopenClosedTab") {
    void context.dispatchUI({ type: "reopenClosedTab" });
    return;
  }
  if (action.type === "newWorkspaceHere") {
    context.createWorkspaceHere();
    return;
  }
  if (action.type === "renameWorkspace") {
    context.renameWorkspace();
    return;
  }

  if (action.type === "closeWorkspace") {
    context.closeWorkspace();
    return;
  }

  if (action.type === "zoom") {
    adjustFontSize(action.delta);
    adjustViewerFontSize(action.delta);
    return;
  }
  if (action.type === "zoomReset") {
    resetFontSize();
    resetViewerFontSize();
    return;
  }
  const snapshot = context.getSnapshot();
  if (snapshot === null) return;
  if (action.type === "togglePaneMaximize") {
    if (!context.togglePaneMaximize?.()) context.showNotice?.("Split the workspace to maximize a pane");
    return;
  }
  if (action.type === "lastUsedTab") {
    const target = context.lastUsedTab?.();
    if (target == null) context.showNotice?.("No previous tab");
    else void revealTab(context, target);
    return;
  }
  if (action.type === "nextNeedsInputTab") {
    const target = findNextNeedsInputTab(snapshot);
    if (target === null) context.showNotice?.("No tabs need input");
    else void revealTab(context, target);
    return;
  }
  if (action.type === "toggleTerminalSearch") {
    if (context.toggleTerminalSearch?.() !== true) {
      context.showNotice?.("Find works only in a running terminal tab");
    }
    return;
  }
  if (action.type === "switchWorkspace") {
    const target = workspaceAtOrdinal(
      snapshot.state.workspaces.map((w) => w.id),
      action.ordinal,
    );
    if (target === null || target === snapshot.state.activeWorkspace) return;
    void context.dispatchUI({ type: "switchWorkspace", workspace: target });
    return;
  }
  if (action.type === "cycleWorkspace") {
    const target = nextWorkspace(
      snapshot.state.workspaces.map((w) => w.id),
      snapshot.state.activeWorkspace,
      action.delta,
    );
    if (target === null) return;
    void context.dispatchUI({ type: "switchWorkspace", workspace: target });
    return;
  }
  const ws = activeWorkspace(snapshot);
  if (ws === null) return;
  if (action.type === "focusPane") {
    const target = paneInDirection(context.paneRects(), ws.activePane, action.dir);
    if (target === null) return;
    void context.dispatchUI({ type: "focusPane", pane: target });
    return;
  }

  const pane = ws.panes[String(ws.activePane)];
  if (action.type === "newTab") {
    const tab =
      action.kind === "terminal"
        ? ({ type: "terminal", cwd: paneTerminalCwd(pane) } as const)
        : ({ type: "folderBrowser", path: null } as const);
    void context.dispatchUI({ type: "createTab", pane: ws.activePane, tab });
    return;
  }
  if (action.type === "splitPane" || action.type === "splitPaneAuto") {
    const rect = action.type === "splitPaneAuto"
      ? context.paneRects().find((item) => item.pane === ws.activePane)
      : undefined;
    const direction = action.type === "splitPane"
      ? action.direction
      : rect !== undefined && rect.w >= rect.h ? "horizontal" : "vertical";
    void context.dispatchUI({
      type: "splitPane",
      pane: ws.activePane,
      direction,
      tab: { type: "terminal", cwd: paneTerminalCwd(pane) },
    });
    return;
  }
  if (pane === undefined) return;
  if (action.type === "closeTab") {
    if (pane.activeTab === null) return;
    void context.dispatchUI({ type: "closeTab", tab: pane.activeTab });
    return;
  }
  const target = nextTab(
    pane.tabs.map((t) => t.id),
    pane.activeTab,
    action.delta,
  );
  if (target === null) return;
  void context.dispatchUI({ type: "activateTab", tab: target });
}

/** 탭을 연다 — 탭 ID 하나로 부른다 (대기 탭 이동과 토스트 클릭이 같은 함수를 쓴다).
 *  최신 스냅샷에서 그 탭의 워크스페이스·pane 을 찾고, 없으면 아무 일도 하지 않는다.
 *  이미 만족한 단계는 건너뛰고, 나머지를 `activateTab` → `focusPane` → `switchWorkspace` 순서로 보낸다.
 *  전환을 마지막에 보내는 이유: 코어의 activateTab·focusPane 은 비활성 워크스페이스에도 적용되므로 목적지를 한 번만 그린다.
 *  한 단계가 null(실패·취소)이면 뒤 단계는 보내지 않는다. */
export async function revealTab(
  context: Pick<NavigationContext, "getSnapshot" | "dispatchUI">,
  tab: TabId,
): Promise<void> {
  const snapshot = context.getSnapshot();
  if (snapshot === null) return;
  const found = locateTab(snapshot, tab);
  if (found === null) return;
  const { ws, pane } = found;
  const steps: Command[] = [];
  if (pane.activeTab !== tab) steps.push({ type: "activateTab", tab });
  if (ws.activePane !== pane.id) steps.push({ type: "focusPane", pane: pane.id });
  if (ws.id !== snapshot.state.activeWorkspace) steps.push({ type: "switchWorkspace", workspace: ws.id });
  for (const step of steps) {
    if ((await context.dispatchUI(step)) === null) return;
  }
}

/** 토스트 클릭 — 탭을 열고 그 탭에 입력 포커스를 준다. 탭이 최신 스냅샷에 없으면 아무 일도 하지 않는다.
 *  포커스 보호 중인 입력(`data-keep-focus`)에 커서가 있으면 먼저 놓는다. 그대로 두면 포커스 요청이 버려진다.
 *  명령이 하나도 나가지 않으면 완료 뒤 포커스 보상도 없으므로, 포커스 요청은 항상 여기서 보낸다. */
export async function handleNotificationClick(
  context: NavigationContext,
  tab: TabId,
  requestFocus: (req: FocusRequest) => void,
): Promise<void> {
  const snapshot = context.getSnapshot();
  if (snapshot === null || locateTab(snapshot, tab) === null) return;
  const focused = document.activeElement;
  if (focused instanceof HTMLElement && focused.dataset.keepFocus !== undefined) focused.blur();
  await revealTab(context, tab);
  requestFocus({ kind: "tab", tab });
}

function locateTab(snapshot: StateSnapshot, tab: TabId): { ws: Workspace; pane: Pane } | null {
  for (const ws of snapshot.state.workspaces) {
    for (const pane of Object.values(ws.panes)) {
      if (pane.tabs.some((t) => t.id === tab)) return { ws, pane };
    }
  }
  return null;
}
