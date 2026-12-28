import { IS_MAC } from "../shared/platform";
import { closingMarkdownDrafts, discardMarkdownDraft, hasMarkdownDrafts, reportMarkdownDraftState } from "../features/viewers/markdown/drafts";
import type { MarkdownDraftReporter } from "../features/viewers/markdown/drafts";
import { createNotepadLifecycle } from "./lifecycle";
import type { NotepadLifecycle } from "./lifecycle";
import type { NotepadHost } from "../features/notepad/view";
import { handleNotificationClick, installNavKeys } from "./navigation/actions";
import type { NavigationContext } from "./navigation/actions";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";

import { installActivityPing } from "./activity-ping";
import {
  dispatch,
  getDiagnostics,
  getResetEnabled,
  getState,
  getUpdateInfo,
  getUiSettings,
  getWslStatus,
  notesWorkspaceHasContent,
  notifyToast,
  onToastActivated,
  onUpdateChecked,
  onWslStatusChanged,
  openSettingsFile,
  openUrl,
  pickWorkspaceFolder,
  recheckWsl,
  remoteStatus,
  resetUi,
  userActivity,
} from "../infrastructure/backend";
import type { WslStatus } from "../infrastructure/backend";
import { applyBrowserSettings } from "../features/browser/settings";
import { WslBanner } from "../features/wsl/banner";
import { copyText } from "../features/wsl/clipboard";
import { WSL_INSTALL_URL } from "../features/wsl/notice";
import {
  detectNeedsInputOnset,
  needsInputToasts,
  needsInputToastTargets,
} from "../features/notifications/needs-input";
import { formatCommandError } from "../shared/command-error";
import { activeTerminalCwd, activeWorkspace, currentFolderWorkspace } from "../shared/keys";
import { applyWindowsShellSettings, isPowerShellMode } from "../shared/windows-shell";
import { applyThemeMarker } from "../shared/theme";
import { openPairingDialog } from "../features/pairing/dialog";
import { Sidebar } from "../features/workspace/sidebar";
import type { Inbox } from "../features/notifications/inbox";
import { Store } from "./store";
import { SwitchTracer } from "../features/workspace/switch-trace";
import type { SwitchReport } from "../features/workspace/switch-trace";
import { installFrontEndLogging } from "../infrastructure/logging";
import { applyTerminalSettings } from "../features/terminal/settings";
import { applyHighlightSettings } from "../features/viewers/text/settings";
import { applyViewerFontSettings } from "../features/viewers/viewer-font";
import { applyTabIdSettings } from "../features/workspace/tab-id-settings";
import { initWindowVisibility } from "../infrastructure/window-visibility";
import { WorkspaceView } from "../features/workspace/workspace-view";
import type {
  AgentStatus,
  Command,
  CommandOutput,
  StateSnapshot,
  TabId,
} from "../shared/types";
import { initUpdateNotice as startUpdateNotice } from "./update-notice";
import { installShortcutGuide } from "./shortcut-guide";
import { confirmAction } from "../infrastructure/confirm";
import { handleFileDrop } from "../features/terminal/file-drop";

declare global {
  interface Window {
    __mast: {
      dispatch: typeof dispatch;
      getState: typeof getState;
      reload: () => void;

      // UI 버튼이 없는 개발용 리셋·진단 경로다.
      resetUi: typeof resetUi;

      diagnostics: typeof getDiagnostics;

      lastSwitch: SwitchReport | null;
    };
  }
}

// F5는 터미널 앱에 전달하고 Ctrl+Shift+R만 WebView 리로드로 가로챈다.
// 메모 flush 는 app/lifecycle.ts 가 리로드 직전에 수행한다 (C5).

const ERROR_TTL_MS = 5000;

/** 복사 확인 같은 정보성 안내가 상태 라인에 머무는 시간. */
const INFO_TTL_MS = 4000;

const WINDOW_FOCUS_EVENT = "window-focus";

function requireElement(id: string): HTMLElement {
  const el = document.getElementById(id);
  if (el === null) throw new Error(`missing #${id} element`);
  return el;
}

class App {
  private readonly statusEl = requireElement("status-line");
  private readonly viewEl = requireElement("view");
  private readonly store = new Store();

  private readonly tracer = new SwitchTracer((report) => {
    window.__mast.lastSwitch = report;
  });
  private readonly wsView = new WorkspaceView(
    this.viewEl,
    (cmd) => this.dispatchUI(cmd),
    this.tracer,
    (message) => this.showError(message),
  );
  private readonly sidebar = new Sidebar(
    requireElement("sidebar"),
    (cmd) => this.dispatchUI(cmd),

    () => this.createWorkspaceHere(),
    () => openPairingDialog(),
    (url) => {
      void openUrl(url).catch((err: unknown) => {
        console.debug("[mast] update link failed", err);
      });
    },
    (err) => this.showError(formatCommandError(err)),
    {
      hasContent: (workspace) => this.notepadHasContent(workspace),
      afterClosed: (workspace) => this.notepadAfterClosed(workspace),
    },
    () => this.toggleInbox(),
  );
  private readonly navigation: NavigationContext = {
    getSnapshot: () => this.store.snapshot,
    paneRects: () => this.wsView.paneRects(),
    dispatchUI: (command) => this.dispatchUI(command),
    createWorkspaceHere: () => this.createWorkspaceHere(),
    renameWorkspace: () => this.sidebar.beginRename(),
    closeWorkspace: () => void this.sidebar.closeActive(),
    toggleNotepad: () => this.toggleNotepad(),
    toggleShortcutHelp: () => this.toggleShortcutHelp(),
    toggleTerminalSearch: () => this.wsView.toggleActiveTerminalSearch(),
    toggleInbox: () => this.toggleInbox(),
    isInboxOpen: () => this.inbox !== null,
    togglePaneMaximize: () => this.wsView.togglePaneMaximize(),
    lastUsedTab: () => this.wsView.lastUsedTab(),
    showNotice: (text) => this.flashInfo(text),
  };

  // WSL 준비 안내 배너 — 상태 판정은 백엔드 진단(`get_wsl_status`)이 하고 여기는
  // 문구·버튼만 그린다 (features/wsl/*).
  private readonly wslBanner = new WslBanner(requireElement("wsl-notice"), {
    copy: copyText,
    guide: () => {
      void openUrl(WSL_INSTALL_URL).catch((err: unknown) => {
        console.debug("[mast] WSL install guide failed to open", err);
      });
    },
    recheck: async () => {
      try {
        this.applyWslStatus(await recheckWsl());
      } catch (err) {
        this.showError(formatCommandError(err));
      }
    },
    settings: () => {
      void openSettingsFile().catch((err: unknown) => {
        this.showError(formatCommandError(err));
      });
    },
    notice: (text) => this.flashInfo(text),
  });

  private agentStatuses: Map<TabId, AgentStatus> | null = null;
  private readonly waitingSince = new Map<TabId, number>();
  private inbox: Inbox | null = null;

  private windowFocused = true;

  private focusEventSeen = false;
  private wslStatus: WslStatus | null = null;
  private errorText: string | null = null;
  private errorTimer: ReturnType<typeof setTimeout> | null = null;
  private infoText: string | null = null;
  private infoTimer: ReturnType<typeof setTimeout> | null = null;

  private picking = false;

  /** 첫 토글에서 dynamic import 로 읽는 메모장 view 모듈 (이후 재사용). */
  private notepadModule: Promise<typeof import("../features/notepad/view")> | null = null;
  /** 정상 종료·수동 리로드·부팅 복구의 메모 수명 경계 (C5). */
  private lifecycle: NotepadLifecycle | null = null;
  private draftReporter: MarkdownDraftReporter | null = null;

  // 메모장 서랍과 안내 창이 닫힌 뒤 포커스를 받는 경로 — 활성 pane 에 준다.
  private focusActivePane(): void {
    this.wsView.requestFocus({ kind: "activePane" });
    // requestFocus(activePane)는 다음 렌더에서 해소된다 — 닫힌 직후
    // 포커스가 body 에 남지 않도록 같은 스냅샷을 한 번 반영한다 (구조·크기 불변).
    const snapshot = this.store.snapshot;
    if (snapshot !== null) this.wsView.render(snapshot);
  }

  private notepadHost(): NotepadHost {
    return {
      getSnapshot: () => this.store.snapshot,
      focusActivePane: () => this.focusActivePane(),
      awaitBootRecovery: () => this.lifecycle?.awaitRecovery() ?? Promise.resolve(),
      awaitDirtyReport: IS_MAC
        ? () => this.lifecycle?.awaitDirtyReport() ?? Promise.resolve()
        : undefined,
      refreshDirtyReport: IS_MAC ? () => this.draftReporter?.refresh() : undefined,
    };
  }

  private notepadHasContent(workspace: number): Promise<boolean> {
    return (
      this.lifecycle?.notepadHasContent(workspace, notesWorkspaceHasContent) ??
      notesWorkspaceHasContent(workspace)
    );
  }

  private async notepadAfterClosed(workspace: number): Promise<void> {
    await this.lifecycle?.discardClosedWorkspace(workspace);
    if (this.notepadModule === null) return;
    const module = await this.notepadModule;
    module.closeNotepadAt(workspace);
  }

  async init(): Promise<void> {
    const lifecycle = createNotepadLifecycle({
      confirm: confirmAction,
      hasMarkdownDrafts,
      showError: (err) => this.showError(formatCommandError(err)),
      reload: () => location.reload(),
    });
    this.lifecycle = lifecycle;

    window.__mast = {
      dispatch,
      getState,
      reload: () => {
        void lifecycle.reload();
      },
      resetUi,
      diagnostics: getDiagnostics,
      lastSwitch: null,
    };

    document.body.classList.toggle("platform-macos", IS_MAC);
    // 창 close 확인 가드는 한 번만 등록한다. 등록은 여기서 시작하고 완료는 아래에서 기다린다 —
    // 그 사이의 초기화 순서와 동작은 바꾸지 않는다.
    // 핸들러는 async 다 — @tauri-apps/api 의 onCloseRequested 는 핸들러를 await 한 뒤
    // preventDefault 가 없을 때만 창을 destroy 하므로, flush·확인을 기다리는 동안 창은 닫히지 않는다.
    // 메모 flush 는 Markdown draft 유무와 무관하게 먼저 수행하고, flush 실패·재진입은
    // lifecycle 이 preventDefault 로 막는다 (C5 §1).
    const closeGuard = getCurrentWindow().onCloseRequested((event) => lifecycle.handleClose(event));
    // macOS 의 Dock Quit·로그아웃은 창 close 를 거치지 않고 백엔드의 종료 판정으로 간다.
    // 판정은 Clean 일 때만 확인 없이 끝내고, 그 밖에는 창 close 로 위 가드를 태운다. 그래서
    // 보고는 가드 등록이 끝난 **뒤에만** 시작한다(순서가 계약이다): 백엔드가 Clean·Dirty 를
    // 받은 시점에는 JS 가드가 이미 있다. 등록이 끝나기 전의 짧은 구간에는 백엔드가 Unknown 이라
    // 창 close 를 요청하지만 그 close 를 막을 가드가 아직 없어 확인 없이 끝날 수 있다 —
    // docs/MACOS.md 에 적은 한계다. 등록 실패는 아래의 await 가 드러내며, 그때 보고는
    // 시작하지 않는다. 보고 값은 Markdown dirty 와 메모장 active 의 합성이다 (M1).
    if (IS_MAC) {
      closeGuard.then(
        () => {
          this.draftReporter = reportMarkdownDraftState(
            (state) => invoke("set_markdown_draft_state", { state }),
            window,
            { isExtraDirty: () => lifecycle.isNotepadActive() },
          );
          lifecycle.attachReporter(this.draftReporter);
        },
        () => {},
      );
    }
    this.initUpdateNotice();
    lifecycle.installReloadKey();
    // 부팅 복구 — 백업이 있을 때만 state 모듈을 읽는다. 첫 snapshot 전에 시작해도
    // workspace 생존 확인은 백엔드가 판단한다 (C2). 실패하면 백업을 보존하고
    // 다음 서랍 열기에서 그 scope 로 다시 시도한다.
    void lifecycle.recover().catch((err: unknown) => {
      console.error("notepad recovery failed", err);
    });
    installShortcutGuide();
    try {
      installActivityPing(await getResetEnabled(), (visible) => {
        void userActivity(visible).catch((err) => console.error("user_activity failed", err));
      });
    } catch (err) {
      console.error("get_reset_enabled failed", err);
      this.showError(formatCommandError(err));
    }
    this.installWindowFocus();
    this.installToastActivation();
    if (IS_MAC) this.installFileDrop();
    await closeGuard;

    initWindowVisibility().catch((err: unknown) => {
      console.error("window visibility listen failed", err);
    });
    this.initWslNotice();
    installNavKeys(this.navigation);

    try {
      const settings = await getUiSettings();

      // 첫 스냅샷이 뷰를 만들기 전에 설정과 로그를 적용한다.
      applyThemeMarker(settings);
      installFrontEndLogging(settings);
      applyWindowsShellSettings(settings);
      applyTerminalSettings(settings);
      applyBrowserSettings(settings);
      applyViewerFontSettings(settings);
      applyHighlightSettings(settings);
      applyTabIdSettings(settings);
    } catch (err) {
      console.error("get_ui_settings failed", err);
      this.showError(formatCommandError(err));
    }
    const browserButton = document.createElement("button");
    browserButton.textContent = "New browser tab";
    browserButton.className = "new-browser-tab";
    browserButton.id = "empty-browser-button";
    browserButton.addEventListener("click", () => {
      void invoke("browser_request", {request: {action: "open", url: ""}}).catch(err => this.showError(formatCommandError(err)));
    });
    requireElement("wsl-notice").after(browserButton);
    await this.initRemote();
    this.store.subscribe((snapshot) => this.render(snapshot));
    await this.store.init();
  }

  private initUpdateNotice(): void {
    startUpdateNotice(onUpdateChecked, getUpdateInfo, (info) =>
      this.sidebar.setUpdateInfo(info),
    );
  }

  /** WSL 진단 상태 구독 — **이벤트를 먼저 걸고 캐시를 읽는다** (update notice 와
   *  같은 규율: 부팅 진단이 그 사이에 끝나도 놓치지 않는다). */
  private initWslNotice(): void {
    void (async () => {
      let eventSeen = false;
      try {
        await onWslStatusChanged((status) => {
          eventSeen = true;
          this.applyWslStatus(status);
        });
      } catch (err) {
        console.error("wsl status listen failed", err);
      }
      try {
        const status = await getWslStatus();
        if (!eventSeen) this.applyWslStatus(status);
      } catch (err) {
        console.error("get_wsl_status failed", err);
      }
    })();
  }

  private applyWslStatus(status: WslStatus): void {
    this.wslStatus = status;
    this.wslBanner.render(status);
  }

  /** 진단이 "터미널을 만들 수 없다"고 확정한 상태인가 — 백엔드 스폰 게이트와 같은
   *  판정의 프론트 사본이다. 계약은 백엔드가 지키고, 이 검사는 사용자에게 배너
   *  안내를 먼저 보여 주기 위한 것뿐이다. `probing`(진단 중)은 막지 않는다 —
   *  백엔드가 첫 진단을 기다렸다가 스폰한다. */
  private wslBlocksTerminal(): boolean {
    const state = this.wslStatus?.state;
    return (
      state === "notInstalled" ||
      state === "noDistro" ||
      state === "failed" ||
      state === "timeout"
    );
  }

  private async initRemote(): Promise<void> {
    try {
      const status = await remoteStatus();
      // Local HTTP 서버가 실패로 떠 있으면 알린다. "Connect mobile" 버튼은 이 상태와
      // 무관하게 항상 보인다 — 꺼져 있으면 다이얼로그가 설정·Secure Remote 안내를 한다.
      if (status.state === "failed") {
        this.showError(status.reason ?? "remote surface failed to start");
      }
    } catch (err) {
      console.error("remote_status failed", err);
    }
  }

  // 토스트를 누르면 Rust 가 창을 앞으로 가져온 뒤 탭 ID 를 보낸다. 옮기고 포커스를 주는 일은 `handleNotificationClick` 이다.
  private installToastActivation(): void {
    onToastActivated((tab) => {
      this.inbox?.close();
      this.jumpToTab(tab);
    }).catch((err: unknown) => {
      console.error("toast activation listen failed", err);
    });
  }

  private jumpToTab(tab: TabId): void {
    void handleNotificationClick(this.navigation, tab, (req) => this.wsView.requestFocus(req));
  }

  private toggleInbox(): void {
    void import("../features/notifications/inbox").then(({ Inbox }) => {
      if (this.inbox) return this.inbox.close();
      const snapshot = this.store.snapshot;
      if (!snapshot) return;
      this.inbox = new Inbox(snapshot, this.waitingSince, (tab) => {
        this.inbox = null;
        if (tab !== undefined) this.jumpToTab(tab);
        else if (document.activeElement === document.body || document.activeElement?.matches(".sidebar-inbox")) {
          this.focusActivePane();
        }
      });
    }).catch((err: unknown) => this.showError(formatCommandError(err)));
  }

  private installWindowFocus(): void {
    listen<boolean>(WINDOW_FOCUS_EVENT, (event) => {
      this.focusEventSeen = true;
      this.windowFocused = event.payload;
    }).catch((err: unknown) => {
      console.error("window focus listen failed", err);
    });

    void (async () => {
      try {
        const focused = await getCurrentWindow().isFocused();
        // 늦게 끝난 초기 조회가 더 최신 포커스 이벤트를 덮어쓰지 않게 한다.
        if (!this.focusEventSeen) this.windowFocused = focused;
      } catch (err) {
        console.error("window focus query failed", err);
      }
    })();
  }

  // 메모장 서랍은 첫 토글에서만 읽는다 — 진입 청크에 view·DOM·timer 가 실리지 않는다.
  private toggleNotepad(): void {
    this.notepadModule ??= import("../features/notepad/view").then(async (module) => {
      // view 가 쓰는 state singleton 을 수명 경계에도 연결한다 (dirty 합성·flush).
      const state = await import("../features/notepad/state");
      this.lifecycle?.attachState(state.notepadState);
      this.draftReporter?.refresh();
      return module;
    });
    void this.notepadModule
      .then((module) => module.toggleNotepad(this.notepadHost()))
      .catch((err: unknown) => {
        // 모듈 로드 실패는 다음 토글에서 다시 시도한다.
        this.notepadModule = null;
        console.error("notepad toggle failed", err);
        this.showError(formatCommandError(err));
      });
  }

  // 안내 창도 첫 키 입력에서만 읽는다. 열림 상태는 모듈이 갖고, 읽기 실패는 다음 키가 다시 읽는다.
  private toggleShortcutHelp(): void {
    void import("../features/shortcut-help/view")
      .then((module) => module.toggleShortcutHelp(() => this.focusActivePane()))
      .catch((err: unknown) => {
        console.error("shortcut help toggle failed", err);
        this.showError(formatCommandError(err));
      });
  }

  // Finder 에서 터미널로 끌어 놓은 파일 경로를 그 pane 에 붙여넣는다 (features/terminal/file-drop.ts).
  // Windows 는 드롭 경로의 WSL 변환이 없어 설치하지 않는다.
  private installFileDrop(): void {
    getCurrentWebview()
      .onDragDropEvent((event) => {
        handleFileDrop(
          event.payload,
          (x, y) => this.wsView.terminalAtPoint(x, y),
          (message) => this.showError(message),
        );
      })
      .catch((err: unknown) => {
        console.error("file drop listen failed", err);
      });
  }

  private createWorkspaceHere(): void {
    // 백엔드 스폰 게이트가 계약이지만, 사용자에게는 `spawnFailed` 원문 대신 배너
    // 안내를 먼저 보여 준다 (배너가 이미 화면에 있다).
    if (this.wslBlocksTerminal()) {
      this.showError("cannot create a terminal: WSL is not ready — see the notice above");
      return;
    }
    const snapshot = this.store.snapshot;
    const ws = snapshot === null ? null : activeWorkspace(snapshot);
    if (ws === null) {
      void this.openWorkspacePicker();
      return;
    }
    const cwd = activeTerminalCwd(ws);
    if (cwd === null) {
      this.showError("cannot create a workspace here: current directory unknown");
      return;
    }

    const created = currentFolderWorkspace(cwd, ws.distro, {
      mac: IS_MAC,
      powershell: isPowerShellMode(),
    });
    if ("error" in created) {
      this.showError(created.error);
      return;
    }
    void this.dispatchUI({
      type: "createWorkspace",
      name: created.name,
      rootPath: created.rootPath,
      distro: created.distro,
      tab: { type: "terminal", cwd: null },
    });
  }

  private async openWorkspacePicker(): Promise<void> {
    if (this.picking) return;
    if (this.wslBlocksTerminal()) {
      this.showError("cannot create a terminal: WSL is not ready — see the notice above");
      return;
    }
    this.picking = true;
    try {
      const picked = await pickWorkspaceFolder();
      if (picked === null) return;
      await this.dispatchUI({
        type: "createWorkspace",
        name: picked.name,
        rootPath: picked.linux_path,
        distro: picked.distro,
        tab: { type: "terminal", cwd: null },
      });
    } catch (err) {
      console.error("pick_workspace_folder failed", err);
      this.showError(formatCommandError(err));
    } finally {
      this.picking = false;
    }
  }

  private async dispatchUI(cmd: Command): Promise<CommandOutput | null> {
    let traceToken: number | null = null;
    try {
      const closing = cmd.type === "closeTab" || cmd.type === "closePane" || cmd.type === "closeWorkspace";
      const closingDrafts = closing ? closingMarkdownDrafts(cmd, this.store.snapshot) : [];
      if (closing && await this.wsView.closingReview(cmd) && !(await confirmAction("Close and discard local review comments?"))) return null;
      if (closingDrafts.length > 0 && !(await confirmAction("Close and discard unsaved Markdown edits?"))) return null;
      // 전환 계측은 개발 빌드(`npm run tauri dev`)에서만 켠다. begin 이 없으면 tracer 의
      // 나머지 호출은 모두 no-op 이다.
      if (import.meta.env.DEV && cmd.type === "switchWorkspace") {
        const active = this.store.snapshot?.state.activeWorkspace ?? null;
        if (active !== cmd.workspace) {
          traceToken = this.tracer.begin(cmd.workspace, performance.now());
        }
      }
      const out = await dispatch(cmd);
      for (const tab of closingDrafts) discardMarkdownDraft(tab);
      this.clearError();
      this.compensateFocus(cmd, out);
      return out;
    } catch (err) {
      if (traceToken !== null) this.tracer.discard(traceToken);
      if (cmd.type === "reopenClosedTab" && (err as { type?: string } | null)?.type === "noClosedTab") {
        this.flashInfo(formatCommandError(err));
        return null;
      }
      console.error("dispatch failed", cmd, err);
      this.showError(formatCommandError(err));
      return null;
    }
  }

  // 명령 응답과 스냅샷의 도착 순서가 달라도 requestFocus가 렌더 이후 포커스를 보상한다.
  private compensateFocus(cmd: Command, out: CommandOutput): void {
    if (out.type === "tabReopened") {
      this.wsView.requestFocus({ kind: "reopen", tab: out.tab, resume: out.resume });
      return;
    }
    if (out.type === "tabCreated") {
      this.wsView.requestFocus({ kind: "tab", tab: out.tab });
      return;
    }
    if (out.type === "paneCreated" && out.tab !== null) {
      this.wsView.requestFocus({ kind: "tab", tab: out.tab });
      return;
    }
    if (out.type === "workspaceCreated" && out.tab !== null) {
      this.wsView.requestFocus({ kind: "tab", tab: out.tab });
      return;
    }
    if (cmd.type === "activateTab") {
      this.wsView.requestFocus({ kind: "tab", tab: cmd.tab });
      return;
    }
    if (cmd.type === "focusPane") {
      this.wsView.requestFocus({ kind: "pane", pane: cmd.pane });
      return;
    }
    if (
      cmd.type === "closeTab" ||
      cmd.type === "closePane" ||
      cmd.type === "closeWorkspace" ||
      cmd.type === "switchWorkspace"
    ) {
      this.wsView.requestFocus({ kind: "activePane", after: cmd });
    }
  }

  private showError(text: string): void {
    this.errorText = text;
    if (this.errorTimer !== null) clearTimeout(this.errorTimer);
    this.errorTimer = setTimeout(() => {
      this.errorTimer = null;
      this.clearError();
    }, ERROR_TTL_MS);
    this.renderStatusLine();
  }

  /** 정보성 안내 — 복사 확인처럼 오류가 아닌 한 줄. 같은 타이머 규율을 쓴다. */
  private flashInfo(text: string): void {
    this.infoText = text;
    if (this.infoTimer !== null) clearTimeout(this.infoTimer);
    this.infoTimer = setTimeout(() => {
      this.infoTimer = null;
      this.infoText = null;
      this.renderStatusLine();
    }, INFO_TTL_MS);
    this.renderStatusLine();
  }

  private clearError(): void {
    if (this.errorTimer !== null) {
      clearTimeout(this.errorTimer);
      this.errorTimer = null;
    }
    if (this.errorText === null) return;
    this.errorText = null;
    this.renderStatusLine();
  }

  private render(snapshot: StateSnapshot): void {
    const emptyBrowser = document.getElementById("empty-browser-button");
    if (emptyBrowser) emptyBrowser.hidden = snapshot.state.workspaces.length > 0;
    this.tracer.markSnapshot(snapshot.state.activeWorkspace, performance.now());
    this.notifyNeedsInput(snapshot);
    this.inbox?.update(snapshot);
    this.sidebar.render(snapshot);
    this.wsView.render(snapshot);
    if (this.lifecycle !== null) {
      // snapshot 에서 사라진 워크스페이스의 초안은 저장하지 않고 버린다 (D05).
      void this.lifecycle
        .discardClosedDrafts(snapshot.state.workspaces.map((workspace) => workspace.id))
        .catch((err: unknown) => console.error("notepad draft cleanup failed", err));
    }
    if (this.notepadModule !== null) {
      // 서랍이 열려 있을 때만 모듈이 워크스페이스 전환을 따라간다.
      void this.notepadModule
        .then((module) => module.syncNotepad(snapshot))
        .catch((err: unknown) => console.error("notepad sync failed", err));
    }

    this.tracer.settle();
  }

  // 첫 스냅샷은 기준선이며 알리지 않는다. 이후 실제 needsInput 전이만 토스트로 보낸다.
  private notifyNeedsInput(snapshot: StateSnapshot): void {
    const { onsets, next } = detectNeedsInputOnset(
      this.agentStatuses,
      snapshot.state.workspaces,
    );
    this.agentStatuses = next;
    for (const id of this.waitingSince.keys()) {
      if (next.get(id) !== "needsInput") this.waitingSince.delete(id);
    }
    for (const { tabId } of onsets) this.waitingSince.set(tabId, Date.now());
    const targets = needsInputToastTargets(
      onsets,
      snapshot.state.activeWorkspace,
      this.windowFocused,
    );
    for (const toast of needsInputToasts(targets, snapshot.state.workspaces)) {
      notifyToast(toast.title, toast.body, toast.logLabel, toast.tabId).catch((err) => {
        console.debug("[mast] needsInput toast failed", err);
      });
    }
  }

  private renderStatusLine(): void {
    const parts: string[] = [];
    if (this.errorText !== null) parts.push(`ERROR: ${this.errorText}`);
    if (this.infoText !== null) parts.push(this.infoText);
    this.statusEl.textContent = parts.join(" · ");
    this.statusEl.classList.toggle("error", this.errorText !== null);
    this.statusEl.hidden = parts.length === 0;
  }
}

async function main(): Promise<void> {
  const app = new App();
  await app.init();
}

main().catch((err) => {
  console.error("app bootstrap failed", err);

  const el = document.getElementById("status-line");
  if (el !== null) {
    el.textContent = `bootstrap failed: ${String(err)}`;
    el.classList.add("error");
    el.hidden = false;
  }
});
