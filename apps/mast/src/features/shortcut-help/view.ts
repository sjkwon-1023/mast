// 단축키·`mast` 명령 안내 창 (Windows `Alt+Shift+/` · macOS `⌘/`).
// 키를 처음 누를 때 dynamic import 로 읽히고, 비모달 <dialog> 로 뜬다 — 뒤의 pane 입력을 막지 않는다.
// 닫혀 있는 동안에는 DOM·리스너·타이머가 없다. 키 판정은 shared/keys.ts 의 keyAction 이 맡고,
// 아래 표는 화면과 테스트의 기준일 뿐이다.

import type { KeyAction } from "../../shared/keys";
import { IS_MAC } from "../../shared/platform";
import { isPowerShellMode } from "../../shared/windows-shell";

/** 키 안내 한 줄. `windows`·`mac` 중 현재 플랫폼 표기만 보인다. 별칭은 " / " 로 나눈다.
 *  `type` 이 있으면 전역 키다 — 그 조합을 keyAction 에 넣으면 이 동작이 나와야 한다 (테스트가 확인한다).
 *  없으면 담당 표면(터미널·찾기 줄·창)을 적은 안내일 뿐이라 keyAction 이 가로채지 않는다.
 *  `wslOnly` 는 PowerShell 모드에서 숨긴다 (폴더 탐색 탭은 WSL 전용이다). */
interface ShortcutHelpRow {
  windows: string;
  mac: string;
  label: string;
  type?: KeyAction["type"];
  wslOnly?: boolean;
}

/** `mast` 명령 한 줄. `usage` 는 CLI 사용법 문구와 글자 그대로 맞춘다 (테스트가 두 CLI의 도움말 출력과 대조한다). */
interface MastCommandRow {
  usage: string;
  label: string;
  wslOnly?: boolean;
}

export const SHORTCUT_HELP_ROWS: readonly ShortcutHelpRow[] = [
  { windows: "Ctrl+1–9 / Alt+1–9", mac: "⌘1–9", label: "Switch to a workspace by its sidebar position", type: "switchWorkspace" },
  {
    windows: "Ctrl+Shift+[ / Ctrl+Shift+] / Alt+Shift+[ / Alt+Shift+]",
    mac: "⌘⇧[ / ⌘⇧]",
    label: "Previous / next workspace",
    type: "cycleWorkspace",
  },
  { windows: "Alt+Shift+↑ ↓ ← → / Ctrl+Alt+↑ ↓ ← →", mac: "⌘⌥↑ ↓ ← →", label: "Move focus to the neighboring pane", type: "focusPane" },
  { windows: "Ctrl+Tab / Ctrl+Shift+Tab", mac: "⌃Tab / ⌃⇧Tab", label: "Next / previous tab in the pane", type: "cycleTab" },
  { windows: "Alt+Shift+L", mac: "⌘⇧L", label: "Return to the last used tab across workspaces", type: "lastUsedTab" },
  { windows: "Alt+Shift+Z", mac: "⌘⇧Enter", label: "Maximize or restore the focused pane", type: "togglePaneMaximize" },
  { windows: "Alt+Shift+I", mac: "⌘⇧I", label: "Show or hide all tabs waiting for input", type: "toggleInbox" },
  { windows: "Alt+Shift+U", mac: "⌘⇧U", label: "Jump to the next tab waiting for input", type: "nextNeedsInputTab" },
  { windows: "Alt+Shift+F", mac: "⌘F", label: "Find text in the active terminal", type: "toggleTerminalSearch" },
  { windows: "Ctrl+Shift+T / Alt+Shift+T", mac: "⌘T", label: "New terminal tab", type: "newTab" },
  {
    windows: "Ctrl+Shift+B / Alt+Shift+B",
    mac: "⌘⇧B",
    label: "New folder browser tab",
    type: "newTab",
    wslOnly: true,
  },
  { windows: "Ctrl+Shift+W / Alt+Shift+W", mac: "⌘W", label: "Close the active tab", type: "closeTab" },
  { windows: "Alt+Shift+R", mac: "⌘⇧T", label: "Reopen the last closed tab", type: "reopenClosedTab" },
  { windows: "Ctrl+Shift+D", mac: "⌘⇧D", label: "Split the pane top and bottom", type: "splitPane" },
  { windows: "Alt+Shift+D", mac: "⌘D", label: "Split along the pane's longer side", type: "splitPaneAuto" },
  {
    windows: "Ctrl+Shift+N / Alt+Shift+N",
    mac: "⌘N",
    label: "New workspace in the active terminal's folder",
    type: "newWorkspaceHere",
  },
  { windows: "Ctrl+Shift+Q / Alt+Shift+Q", mac: "⌘⇧W", label: "Close the workspace", type: "closeWorkspace" },
  { windows: "Ctrl+Shift+M / Alt+Shift+M", mac: "⌘⇧M", label: "Show or hide the notepad", type: "toggleNotepad" },
  { windows: "Alt+Shift+/", mac: "⌘/", label: "Show or hide this list", type: "toggleShortcutHelp" },
  {
    windows: "Ctrl+= / Ctrl++",
    mac: "⌘= / ⌘+",
    label: "Larger text in terminals and viewers (this session)",
    type: "zoom",
  },
  { windows: "Ctrl+-", mac: "⌘-", label: "Smaller text in terminals and viewers (this session)", type: "zoom" },
  { windows: "Ctrl+0", mac: "⌘0", label: "Reset text size to the saved setting", type: "zoomReset" },
  { windows: "F2", mac: "Fn+F2", label: "Rename the active workspace", type: "renameWorkspace" },
  // 담당 표면 안내 — 전역 키가 아니다 (type 없음).
  { windows: "Ctrl+Home / Ctrl+End", mac: "Fn+← / Fn+→", label: "Jump to the first or latest terminal output" },
  { windows: "Ctrl+C / Ctrl+Shift+C", mac: "⌘C", label: "Copy the terminal selection (Ctrl+C with nothing selected still interrupts)" },
  { windows: "Ctrl+V / Ctrl+Shift+V / Shift+Insert", mac: "⌘V", label: "Paste into the terminal" },
  { windows: "Enter / Shift+Enter / Esc", mac: "Enter / ⇧Enter / Esc", label: "In the find bar: search up, search down, close" },
  { windows: "Ctrl+Shift+R", mac: "⌘⇧R", label: "Reload the window" },
];

export const MAST_COMMANDS: readonly MastCommandRow[] = [
  { usage: "mast ls", label: "List the tabs in this workspace", wslOnly: true },
  {
    usage: "mast read [--lines N] <target>",
    label: "Print the last lines of another tab (off until paneRead is on)",
    wslOnly: true,
  },
  { usage: "mast send --agent <target> <text...>", label: "Paste and submit a message to an agent such as Codex", wslOnly: true },
  { usage: "mast send [-l] <target> <text...>", label: "Type text into another tab (-l: fill it without submitting)", wslOnly: true },
  { usage: "mast send --receipt <target> <text...>", label: "Send one agent task with a request ID and reply instructions", wslOnly: true },
  { usage: "mast receipt [ID]", label: "Check this session’s deliveries and replies", wslOnly: true },
  { usage: "mast ack ID [result...]", label: "Acknowledge a task from its receiving tab", wslOnly: true },
  { usage: "mast open [--pane ID | --split ID right|down] [--] <path>", label: "Show a file in a viewer pane", wslOnly: true },
  {
    usage: "mast diff [--pane ID | --split ID right|down] [--] [path]",
    label: "Show the Git changes of a repository in a viewer pane",
    wslOnly: true,
  },
  { usage: "mast config", label: "Show or change saved settings", wslOnly: true },
  { usage: "mast update", label: "Update mast with its installer script" },
  { usage: "mast browser --help", label: "Inspect and control browser tabs", wslOnly: true },
  { usage: "mast id", label: "Print this tab's id", wslOnly: true },
  { usage: "mast layout", label: "Print this workspace's panes and their sizes as JSON", wslOnly: true },
];

/** 열린 창, 열 때 포커스가 있던 요소, 포커스를 받을 활성 pane. 닫혀 있으면 null — 열림 상태는 이 모듈만 갖는다. */
let shown: {
  dialog: HTMLDialogElement;
  focusBefore: HTMLElement | null;
  focusActivePane: () => void;
} | null = null;

export function toggleShortcutHelp(focusActivePane: () => void): void {
  if (shown !== null) closeShortcutHelp();
  else showShortcutHelp(focusActivePane);
}

function showShortcutHelp(focusActivePane: () => void): void {
  const active = document.activeElement;
  const focusBefore = active instanceof HTMLElement && active !== document.body ? active : null;
  const dialog = buildDialog();
  // 붙인 뒤에 open 을 세운다. 뷰어 브라우저는 dialog[open] 의 속성 변화를 보고 자신을 숨긴다.
  document.body.append(dialog);
  dialog.setAttribute("open", "");
  dialog.addEventListener("keydown", onDialogKeydown);
  shown = { dialog, focusBefore, focusActivePane };
  dialog.focus();
}

function closeShortcutHelp(): void {
  if (shown === null) return;
  const { dialog, focusBefore, focusActivePane } = shown;
  shown = null;
  const focusWasInside = dialog.contains(document.activeElement);
  // 떼기 전에 open 을 내린다 — 뷰어 브라우저가 숨김을 풀 시점을 알아챈다 (메모장과 같은 순서).
  dialog.removeAttribute("open");
  dialog.remove();
  // 사용자가 창 밖(터미널 등)을 눌러 포커스를 옮겼다면 그대로 둔다.
  if (!focusWasInside) return;
  focusBefore?.focus();
  // 돌려줄 요소가 없거나 숨겨져 받지 못하면 포커스가 body 에 남는다 — 활성 pane 이 받는다 (메모장과 같다).
  if (document.activeElement === null || document.activeElement === document.body) focusActivePane();
}

function onDialogKeydown(ev: KeyboardEvent): void {
  if (ev.key !== "Escape") return;
  ev.preventDefault();
  ev.stopPropagation();
  closeShortcutHelp();
}

function buildDialog(): HTMLDialogElement {
  const powershell = isPowerShellMode();
  const dialog = document.createElement("dialog");
  // showModal 을 쓰지 않는다 — 뒤의 pane 입력을 막지 않는 비모달 창이다. 포커스를 받으려고 tabindex 만 준다.
  dialog.className = "shortcut-help";
  dialog.tabIndex = -1;
  dialog.setAttribute("aria-label", "Shortcuts and commands");

  const title = document.createElement("h2");
  title.textContent = "Shortcuts and commands";
  const keysHeading = document.createElement("h3");
  keysHeading.textContent = "Keys";
  const commandsHeading = document.createElement("h3");
  commandsHeading.textContent = "mast commands (run them in a Mast terminal)";

  const keys = SHORTCUT_HELP_ROWS.filter((row) => !powershell || row.wslOnly !== true).map(
    (row): [string, string] => [IS_MAC ? row.mac : row.windows, row.label],
  );
  const commands = MAST_COMMANDS.filter((row) => !powershell || row.wslOnly !== true).map(
    (row): [string, string] => [row.usage, row.label],
  );
  dialog.append(
    title,
    keysHeading,
    describeTable(keys, "kbd"),
    commandsHeading,
    describeTable(commands, "code"),
  );
  return dialog;
}

function describeTable(entries: readonly [string, string][], tag: "kbd" | "code"): HTMLTableElement {
  const table = document.createElement("table");
  table.className = "shortcut-help-table";
  const body = document.createElement("tbody");
  for (const [name, label] of entries) {
    const row = document.createElement("tr");
    const head = document.createElement("th");
    head.setAttribute("scope", "row");
    const code = document.createElement(tag);
    code.textContent = name;
    head.append(code);
    const description = document.createElement("td");
    description.textContent = label;
    row.append(head, description);
    body.append(row);
  }
  table.append(body);
  return table;
}
