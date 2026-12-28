import { IS_MAC } from "./platform";
// macOS 가로채기: ⌘1–9 workspace, ⌘⌥방향키 pane, Ctrl(+Shift)+Tab 탭,
// ⌘T 터미널, ⌘⇧B 폴더, ⌘D 자동 분할 / ⌘⇧D 세로 분할, ⌘N workspace,
// ⌘⇧[ / ] 이전/다음 workspace, ⌘W 탭 닫기 / ⌘⇧W workspace 닫기,
// ⌘⇧M 메모장 토글, ⌘⇧U 다음 대기 탭, ⌘F 터미널 찾기, ⌘/ 단축키 안내 창, ⌘+ / - / 0 확대·축소, F2(Fn+F2) 이름 바꾸기. ⌘C/V 편집, ⌘⇧R 새로고침, ⌘Q 종료는
// 담당이 따로 있다. 터미널 안의 ⌘←/→/⌫ 줄 편집, ⌘K 지우기, Fn+↑/↓/←/→ 스크롤,
// ⇧Fn+↑/↓ 는 아래 표의 macOS 행(features/terminal/view.ts 소유)이다. 목록에 없는
// Ctrl/Option 조합은 계속 PTY 몫이다 (Option+←/→ 의 `ESC b`/`ESC f` 는
// features/terminal/interaction.ts::macTerminalKeyAction 이 보낸다).
// 키보드 판정 — DOM 무의존 순수 모듈.
//
// 3층 구조(워크스페이스 / pane / 탭)의 이동 키와, 마우스로만 되던 조작
// (탭 생성·닫기·분할·새 워크스페이스)의 전역 단축키를 한곳에서 판정한다.
// 여기서 계산하는 건 "이 keydown 이 어떤 동작인가"와 "그 이동의 대상이
// 무엇인가"까지고, 스냅샷 해석·dispatch·preventDefault 배선은 app/main.ts 글루,
// pane 기하 실측은 workspace-view 의 paneRects() 가 맡는다.
//
// ## 키보드 가로채기 목록 (canonical)
//
// 앱이 가로채는 키의 **전량**이다. 여기 없는 키는 전부 터미널(PTY) 소유다.
// 가로채기를 추가·변경하면 이 표를 같이 갱신한다 (목록과 코드를 한곳에 두기
// 위한 계약 — 표가 정본이다).
//
// | 키 | 동작 | 가로채는 곳 |
// |---|---|---|
// | `Ctrl+1`~`9` / `Alt+1`~`9` | 워크스페이스 전환 (사이드바 순서 1-based) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+↑/↓/←/→` · `Ctrl+Alt+↑/↓/←/→` | pane 포커스 이동 (기하학적 인접). `Ctrl+Shift+방향키`는 가로채지 않는다 — 편집기의 단어 선택 몫 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Tab` / `Ctrl+Shift+Tab` | 활성 pane 의 탭 순환 (다음/이전, 끝에서 순환) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+L` (macOS `⌘⇧L`) | 워크스페이스를 가로질러 직전에 사용한 열린 탭으로 이동 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+Z` (macOS `⌘⇧Enter`) | 현재 패널 최대화 및 원래 분할 복귀 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+I` (macOS `⌘⇧I`) | 모든 워크스페이스의 입력 대기 목록 열기 및 닫기 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+U` (macOS `⌘⇧U`; `Ctrl+Shift+U` 는 터미널 몫) | 다음 대기 탭으로 이동 — 터미널이 running 이고 needsInput 인 탭을 현재 위치 다음부터 원형으로 찾아 연다 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+F` (macOS `⌘F`; `Ctrl+Shift+F` 는 터미널 몫) | 활성 pane 의 살아 있는 터미널에서 찾기 줄을 연다 (다시 누르면 닫는다). 보이는 탭이 터미널이 아니면 찾기 줄 대신 상태 줄로 알린다 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+W` / `Alt+Shift+W` | 활성 pane 의 활성 탭 닫기 (뷰어 탭 포함) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+R` (macOS `⌘⇧T`) | 최근 닫은 탭 다시 열기 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+T` / `Alt+Shift+T` | 활성 pane 에 새 터미널 탭 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+B` / `Alt+Shift+B` | 활성 pane 에 새 폴더 탐색 탭 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+D` | 활성 pane 상하 분할 + 터미널 탭 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+D` | 활성 pane 의 긴 축으로 자동 분할 + 터미널 탭 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+N` / `Alt+Shift+N` | 새 워크스페이스 — 활성 터미널의 현재 경로로 즉시 생성 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+[` / `]`, `Alt+Shift+[` / `]` | 이전/다음 워크스페이스 (사이드바 순서, 끝에서 순환) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+Q` / `Alt+Shift+Q` | 활성 워크스페이스 닫기 (실행 중인 터미널 세션이 있으면 confirm) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+M` / `Alt+Shift+M` | 메모장 서랍 토글 (macOS 는 `⌘⇧M`) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Alt+Shift+/` (macOS `⌘/`; `Ctrl+Shift+/` 는 터미널 몫) | 단축키·`mast` 명령 안내 창 토글 (비모달 — 같은 키나 창 안의 Esc 로 닫는다) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+=` / `Ctrl++` | 터미널 **+ 뷰어** 글꼴 확대 (세션 한정 — settings.json 은 그대로) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+-` | 터미널 **+ 뷰어** 글꼴 축소 (세션 한정) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+0` | 터미널·뷰어 글꼴 크기를 각자의 settings.json 기준값으로 리셋 | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `F2` (macOS 는 `Fn+F2` 또는 기능 키 설정) | 활성 워크스페이스 이름 변경 (사이드바 카드 인라인 편집 — 카드 이름 더블클릭도 같은 편집, 키가 아니라 표 밖) | shared/keys.ts 판정 + app/navigation/actions.ts window keydown capture |
// | `Ctrl+Shift+R` | WebView 리로드 (F5 는 쓰지 않는다 — app/main.ts 주석 참조) | app/main.ts installReloadKey |
// | `Ctrl+V` / `Ctrl+Shift+V` / `Shift+Insert` | 붙여넣기 (클립보드 → xterm paste) | features/terminal/view.ts customKeyEventHandler |
// | `Ctrl+C` / `Ctrl+Shift+C` / `Ctrl+Insert` (선택 있을 때만) | 복사 — 선택 없는 `Ctrl+C` 는 SIGINT 로 통과. 복사 뒤 선택을 지운다. macOS 는 `⌘C` 이고 선택을 남긴다(Ctrl+C 는 항상 PTY) | features/terminal/interaction.ts `isCopySelectionKey` (기록 뷰도 같은 판정 — features/viewers/record/view.ts) |
// | `Ctrl+Home` / `Ctrl+End` (macOS Fn+← / Fn+→) | 일반 화면의 첫 출력 / 최신 출력. 과거 페이지에서는 Home·End·PageUp·PageDown·Esc도 탐색에 쓴다. | features/terminal/history.ts (종료 탭 포함) |
// | `Shift+Enter` (터미널 내) | ESC CR 재작성 — Claude Code 줄바꿈 관례 | features/terminal/view.ts customKeyEventHandler |
// | `Alt+↑↓←→` (터미널 내, Shift 없이 — **Windows 만**) | xterm 6.0 기본 Alt 시퀀스(`ESC[1;3X`)를 그대로 PTY 로 보낸다. xterm 5.5 의 Alt→Ctrl 재작성(HACK)은 6.0 에서 삭제돼 mast 는 우회하지 않는다. pane 이동은 `Alt+Shift` 계열이라 여기 닿지 않는다 | xterm 기본 (features/terminal/view.ts customKeyEventHandler 는 통과) |
// | macOS `Option+←` / `Option+→` (터미널 내, Shift·⌘ 없이) | 셸 단어 이동 `ESC b` / `ESC f` (Terminal.app 관례). xterm 6.0 은 이 변환을 삭제했으므로 mast 가 보낸다. `macOptionIsMeta` 설정과 무관. `Option+↑↓` 는 xterm 기본 `ESC[1;3A/B` | features/terminal/interaction.ts::macTerminalKeyAction |
// | macOS `⌘←` / `⌘→` / `⌘⌫` (터미널 내) | 줄 처음 `\x01` / 줄 끝 `\x05` / 줄 지우기 `\x15` 로 PTY 에 보낸다 (Terminal.app·iTerm2 관례) | features/terminal/view.ts customKeyEventHandler + features/terminal/interaction.ts::macTerminalKeyAction |
// | macOS `⌘K` (터미널 내, 일반 버퍼에서만) | 화면 + 스크롤백 지우기 (xterm `clear()`, PTY 에는 보내지 않음). alt 버퍼(vim 등)에서는 가로채지 않는다 | 같은 곳 |
// | macOS `PgUp` / `PgDn` / `Home` / `End` = `Fn+↑/↓/←/→` (터미널 내, 수식 없이) | 일반 버퍼이고 마우스 추적이 꺼져 있을 때만 스크롤백 한 페이지 위/아래·맨 위/맨 아래. alt 버퍼·마우스 추적 중에는 가로채지 않는다(PTY 몫) | 같은 곳 |
// | macOS `Shift+PgUp` / `Shift+PgDn` (터미널 내) | 스크롤하지 않고 `ESC[5~`/`ESC[6~` 를 PTY 로 (Terminal.app 관례 — xterm 기본은 이 조합을 스크롤에 쓴다) | 같은 곳 |
// | `Ctrl+PgUp` / `Ctrl+PgDn` (textViewer 포커스 중에만) | 이전/다음 512KiB 윈도우 | features/viewers/text/view.ts 뷰 내부 keydown |
// | `Ctrl+Home` / `Ctrl+End` (textViewer 포커스 중에만; macOS 는 `⌘↑` / `⌘↓` 도) | 처음/마지막 윈도우 | features/viewers/text/view.ts 뷰 내부 keydown |
// | `PgUp` / `PgDn` (textViewer 포커스 중에만) | 행높이 배수 페이지 스크롤 | features/viewers/text/view.ts 뷰 내부 keydown |
// | `↑↓ Home End PgUp PgDn Enter Backspace` (folderBrowser 포커스 중에만; macOS 는 `⌘↑` 상위 폴더 · `⌘↓` 열기도) | 목록 선택 이동·열기·상위 이동 | features/viewers/folder/view.ts 뷰 내부 keydown |
//
// modifier 규약: 앱 전역 단축키는 `Ctrl+Shift` 와 `Alt+Shift` 별칭을 쓴다.
// plain `Ctrl` 조합은 아래 명시한 예외 외에 셸 소유로 남긴다 — `Ctrl+W` 는 bash 의 단어
// 삭제, `Ctrl+D` 는 EOF, `Ctrl+E` 는 행 끝 이동이라 뺏으면 터미널을 망가뜨린다.
// `Ctrl+Shift+C` · `Ctrl+Shift+V` 는 복사·붙여넣기 관례라 절대 배정하지 않고
// (features/terminal/view.ts 소유), `Ctrl+Shift+R` 은 리로드(app/main.ts 소유)라 여기서 판정하지
// 않는다.
//
// **줌 3키의 예외 (명시)**: `Ctrl+=` · `Ctrl+-` · `Ctrl+0` 은 위 규약을 깨고 plain
// `Ctrl` 계열이다 — 확대/축소/원래대로는 브라우저·에디터 전반의 관례라 `Ctrl+Shift`
// 로 옮기면 아무도 찾지 못한다. 대가는 알고 받아들인다: `Ctrl+-` 는 터미널의 `C-_`
// (bash·emacs 의 undo)를 가려 그 앱들에 영영 닿지 않고, `Ctrl+=`·`Ctrl+0` 도 같은
// 값을 쓰는 앱에서 마찬가지다. `Ctrl+1`~`Ctrl+9` 와 같은 트레이드오프 계열이다
// (되돌린다면 이 표와 keyAction 의 줌 블록을 함께 고친다).
//
// **`F2` 의 트레이드오프 (명시)**: 무수식 F2 는 터미널 앱이 실제로 쓰는 키다
// (mc 의 Rename, 기능키 행을 쓰는 TUI) — 가로채면 그 앱들에 F2 가 영영 닿지
// 않는다. 이 비용을 알고 받아들인 선택이다: "이름 변경 = F2" 는 데스크톱 전반의
// 관례라 대체 키로는 발견되지 않고, F2 를 쓰는 TUI 는 F5 만큼 흔하지 않다.
// F5 를 리로드로 쓰지 않은 판단(대체 키 Ctrl+Shift+R 가 있었다)과 결론이 갈리는
// 자리라 여기 남긴다 — 이름 변경에는 동급의 관례 대체 키가 없다. 되돌린다면
// 이 표와 CTRL_SHIFT_KEYS 를 함께 고치면 된다 (판정·표시 단일 소스).
//
// shift 규약: shift 를 받는 조합은 `Ctrl+Shift+Tab` · 위에 명시한 문자 조합 ·
// pane 이동의 `Alt+Shift+방향키` · 확대 키의 `+`(US 배열에서 `Shift+=` 로 오는 문자)뿐이다.
// `Ctrl+Shift+1` 같은 변형은 판정 대상이 아니다(null) —
// shift 는 레이아웃에 따라 다른 문자를 만들 수 있어 보수적으로 목록에 명시된
// 조합만 가로챈다. `[`·`]` 는 그 예외를 정면으로 만나는 자리라 표기 문자와
// **shift 결과 문자**(`{`·`}`)를 둘 다 매칭한다 (아래 CTRL_SHIFT_KEYS 참조).

import type { Pane, PaneId, SplitDirection, StateSnapshot, TabId, Workspace, WorkspaceId } from "./types";

/** keydown 판정 입력 — KeyboardEvent 의 구조적 부분집합 (DOM 없이 테스트하기
 *  위한 최소 형태). 실코드에서는 이벤트의 key/ctrlKey/altKey/shiftKey/isComposing
 *  을 그대로 옮겨 담으면 된다. */
export interface KeySpec {
  key: string;
  ctrl: boolean;
  meta?: boolean;
  alt: boolean;
  shift: boolean;
  /** 조합 중의 키는 조합기 소유라 가로채지 않는다. */
  isComposing: boolean;
}

/** pane 이동 방향 — 화면 기하 기준 (Windows `Alt+Shift+방향키` 또는 `Ctrl+Alt+방향키`, macOS `⌘⌥방향키`). */
export type PaneDirection = "up" | "down" | "left" | "right";

/** 판정 결과. ordinal 은 1-based 사이드바 순서, delta 는 탭 순환 방향이다.
 *  대상 해석(그 ordinal 의 워크스페이스가 있는가, 활성 pane 이 무엇인가 등)은
 *  글루의 몫 — 여기서는 키가 무슨 동작을 뜻하는지까지만 정한다. */
export type KeyAction =
  | { type: "switchWorkspace"; ordinal: number }
  | { type: "focusPane"; dir: PaneDirection }
  | { type: "cycleTab"; delta: 1 | -1 }
  /** 활성 pane 의 활성 탭 닫기 — 종류 무관(뷰어 탭 포함), 탭 × 버튼과 같은 명령. */
  | { type: "closeTab" }
  | { type: "reopenClosedTab" }
  /** 활성 pane 에 새 탭 — kind 는 NewTab 의 종류 이름을 그대로 쓴다. */
  | { type: "newTab"; kind: "terminal" | "folderBrowser" }
  /** 활성 pane 분할 + 새 터미널 탭 (원자 SplitPane — 헤더 분할 아이콘과 동일). */
  | { type: "splitPane"; direction: SplitDirection }
  | { type: "splitPaneAuto" }
  /** 사이드바 순서로 이전/다음 워크스페이스 (끝에서 순환) — 대상 해석은 글루. */
  | { type: "cycleWorkspace"; delta: 1 | -1 }
  /** 활성 터미널의 현재 경로로 새 워크스페이스를 즉시 만든다 (대화상자 없음 —
   *  키보드 흐름은 "지금 있는 곳에서 바로", 임의 폴더는 사이드바 + 버튼의 픽커가 담당한다). cwd 해석·dispatch 는 글루 몫이다. */
  | { type: "newWorkspaceHere" }
  /** 활성 워크스페이스 닫기 — 사이드바 × 버튼과 **같은 명령**이다. 실행 중인
   *  터미널 세션이 있으면 confirm 을 거치는데, 그 판정·문구는 × 버튼 구현
   *  (features/workspace/sidebar.ts 의 onClose)이 단일 소스라 글루가 그쪽을 그대로 부른다. */
  | { type: "closeWorkspace" }
  /** 활성 워크스페이스 이름의 인라인 편집 시작 — dispatch 가 아닌 UI 액션이다
   *  (편집 확정 시점에 글루가 renameWorkspace 를 보낸다). */
  | { type: "renameWorkspace" }
  /** 글꼴 크기 ±1px (`Ctrl+=`/`Ctrl++` · `Ctrl+-`) — **터미널과 뷰어 둘 다**를
   *  같은 스텝으로 움직인다 (표면별 독립 줌은 없다). 클램프·적용은 terminal/settings
   *  ·viewer-font 의 모듈 상태 소관이고, 상태 스냅샷과 무관한 UI 액션이다. */
  | { type: "zoom"; delta: 1 | -1 }
  /** 터미널·뷰어 글꼴 크기를 각자의 settings.json 기준값으로 되돌린다 (`Ctrl+0`).
   *  두 표면의 기준값은 서로 다를 수 있다 (터미널 기본 13px · 뷰어 12px). */
  | { type: "zoomReset" }
  /** 오른쪽 메모장 서랍 토글 — snapshot 유무와 무관하게 키를 소비한다. */
  | { type: "toggleNotepad" }
  /** 다음 대기 탭으로 이동 (`Alt+Shift+U` · `⌘⇧U`) — 후보 선택과 탭 열기는 글루(actions.ts) 몫이다. */
  | { type: "nextNeedsInputTab" }
  | { type: "toggleInbox" }
  | { type: "togglePaneMaximize" }
  | { type: "lastUsedTab" }
  /** 활성 pane 의 터미널 찾기 줄 토글 (`Alt+Shift+F` · `⌘F`) — 대상 해석과 상태 줄 안내는 글루(actions.ts) 몫이다. */
  | { type: "toggleTerminalSearch" }
  /** 단축키·`mast` 명령 안내 창 토글 (`Alt+Shift+/` · `⌘/`) — 창의 열림·닫힘과 포커스는 features/shortcut-help 가 맡는다. */
  | { type: "toggleShortcutHelp" };

const ARROW_DIRS: Record<string, PaneDirection | undefined> = {
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
};

/** 워크스페이스 전환 키의 ordinal 범위 (`Ctrl+1`~`Ctrl+9` — `Ctrl+0` 은 이 범위가
 *  아니라 줌 리셋이다. 아래 줌 블록이 먼저 판정한다). */
const DIGIT_KEY = /^[1-9]$/;

/** 문자 단축키의 식별자 — 툴팁이 라벨을 요청할 때 쓰는 키다. */
export type ShortcutId =
  | "closeTab"
  | "newTerminalTab"
  | "newFolderTab"
  | "newWorkspace"
  | "prevWorkspace"
  | "nextWorkspace"
  | "closeWorkspace"
  | "toggleNotepad";

/** 문자 단축키 표 (canonical) — 판정(keyAction)과 표시
 *  (shortcutLabel)가 같은 표를 읽으므로 버튼 툴팁이 실제 키와 어긋날 수 없다.
 *  letter 는 소문자 기준이고 매칭은 대소문자를 무시한다 (Shift 가 눌린 keydown 은
 *  `ev.key` 가 대문자로 온다).
 *
 *  shifted 는 "그 키를 Shift 와 함께 누르면 브라우저가 주는 다른 문자"다 —
 *  `[`·`]` 는 `ev.key` 가 `{`·`}` 로 오므로 둘 다 받아야 한다. 표기(라벨)는
 *  언제나 letter 쪽이다.
 *
 *  action 이 값이 아니라 팩토리인 이유: 호출자에게 표의 객체를 그대로 넘기면
 *  외부 변형이 표를 오염시킬 수 있어, 매 판정마다 새 객체를 만든다. */
const CTRL_SHIFT_KEYS: Record<
  ShortcutId,
  { letter: string; shifted?: string; action: () => KeyAction }
> = {
  closeTab: { letter: "w", action: () => ({ type: "closeTab" }) },
  newTerminalTab: { letter: "t", action: () => ({ type: "newTab", kind: "terminal" }) },
  newFolderTab: { letter: "b", action: () => ({ type: "newTab", kind: "folderBrowser" }) },
  newWorkspace: { letter: "n", action: () => ({ type: "newWorkspaceHere" }) },
  prevWorkspace: {
    letter: "[",
    shifted: "{",
    action: () => ({ type: "cycleWorkspace", delta: -1 }),
  },
  nextWorkspace: {
    letter: "]",
    shifted: "}",
    action: () => ({ type: "cycleWorkspace", delta: 1 }),
  },
  closeWorkspace: { letter: "q", action: () => ({ type: "closeWorkspace" }) },
  toggleNotepad: { letter: "m", action: () => ({ type: "toggleNotepad" }) },
};

// 네이티브 Mac 명령 표. Cmd+Q 는 네이티브 quit/close guard 몫이고,
// Cmd+W 는 **탭**을 닫으며 앱 창은 절대 닫지 않는다. Ctrl 은 관례적인
// Ctrl+Tab / Ctrl+Shift+Tab pane 내 탭 순환을 빼면 터미널 몫이다.
const MAC_KEYS: Record<ShortcutId, { letter: string; shift: boolean; shifted?: string; action: () => KeyAction }> = {
  closeTab: { ...CTRL_SHIFT_KEYS.closeTab, shift: false },
  newTerminalTab: { ...CTRL_SHIFT_KEYS.newTerminalTab, shift: false },
  newFolderTab: { ...CTRL_SHIFT_KEYS.newFolderTab, shift: true },
  newWorkspace: { ...CTRL_SHIFT_KEYS.newWorkspace, shift: false },
  prevWorkspace: { ...CTRL_SHIFT_KEYS.prevWorkspace, shift: true },
  nextWorkspace: { ...CTRL_SHIFT_KEYS.nextWorkspace, shift: true },
  closeWorkspace: { letter: "w", shift: true, action: () => ({ type: "closeWorkspace" }) },
  toggleNotepad: { ...CTRL_SHIFT_KEYS.toggleNotepad, shift: true },
};

function macKeyAction(spec: KeySpec): KeyAction | null {
  if (spec.isComposing) return null;
  if (spec.ctrl && !spec.meta && !spec.alt && spec.key === "Tab") {
    return { type: "cycleTab", delta: spec.shift ? -1 : 1 };
  }
  if (!spec.meta || spec.ctrl) {
    return spec.key === "F2" && !spec.meta && !spec.ctrl && !spec.alt && !spec.shift
      ? { type: "renameWorkspace" } : null;
  }
  if (spec.alt) {
    const dir = ARROW_DIRS[spec.key];
    return !spec.shift && dir !== undefined ? { type: "focusPane", dir } : null;
  }
  const letter = spec.key.toLowerCase();
  if (spec.shift && letter === "u") return { type: "nextNeedsInputTab" };
  if (spec.shift && letter === "i") return { type: "toggleInbox" };
  if (spec.shift && letter === "enter") return { type: "togglePaneMaximize" };
  if (spec.shift && letter === "l") return { type: "lastUsedTab" };
  if (!spec.shift && letter === "f") return { type: "toggleTerminalSearch" };
  if (!spec.shift && letter === "/") return { type: "toggleShortcutHelp" };
  if (spec.shift && letter === "t") return { type: "reopenClosedTab" };
  for (const def of Object.values(MAC_KEYS)) {
    if (spec.shift === def.shift && (letter === def.letter || letter === def.shifted)) return def.action();
  }
  if (letter === "d") return spec.shift ? { type: "splitPane", direction: "vertical" } : { type: "splitPaneAuto" };
  if (spec.key === "+" || (!spec.shift && spec.key === "=")) return { type: "zoom", delta: 1 };
  if (spec.shift) return null;
  if (spec.key === "-") return { type: "zoom", delta: -1 };
  if (spec.key === "0") return { type: "zoomReset" };
  if (DIGIT_KEY.test(spec.key)) return { type: "switchWorkspace", ordinal: Number(spec.key) };
  return null;
}

/** 버튼 툴팁에 붙일 단축키 표기 — 표시 문자열의 **단일 소스**다. UI 는 이 함수를
 *  거치지 않고 단축키를 하드코딩하지 않는다 (키를 바꿔도 툴팁이 따라온다). */
export function shortcutLabel(id: ShortcutId, mac = IS_MAC): string {
  if (mac) {
    const def = MAC_KEYS[id];
    return `⌘${def.shift ? "⇧" : ""}${def.letter.toUpperCase()}`;
  }
  const key = CTRL_SHIFT_KEYS[id].letter.toUpperCase();
  return `Alt+Shift+${key}`;
}

/** Alt 를 누른 동안 버튼·카드 위에 뜨는 배지 문구 — 표시의 두 번째 소스가 생기지
 *  않게 표(CTRL_SHIFT_KEYS)에서 같은 문자를 꺼낸다.
 *
 *  배지가 `⇧` 를 함께 쓰는 이유: 이 명령들의 실제 판정은 `Alt` 만으로는 닿지 않고
 *  Shift 까지 요구한다 (keyAction 의 `spec.shift` 조건). 배지가 맨 문자만 보이면
 *  Alt 를 누른 사용자가 그대로 눌렀을 때 아무 일도 일어나지 않아, 안내가 실제 키
 *  동작과 어긋난다. 워크스페이스 ordinal(`Alt+1`~`9`)에는 Shift 가 필요 없으므로
 *  그 배지들은 숫자 그대로다 (sidebar.ts). */
export function shortcutBadge(id: ShortcutId, mac = IS_MAC): string {
  if (mac) {
    const def = MAC_KEYS[id];
    return `${def.shift ? "⇧" : ""}${def.letter.toUpperCase()}`;
  }
  return `⇧${CTRL_SHIFT_KEYS[id].letter.toUpperCase()}`;
}

/** pane 의 표시 탭이 터미널이면 그 cwd — OSC 7 이 배선돼 있으면 마지막 프롬프트 시점의
 *  경로(ADR-0011), 아니면 스폰 시점 경로 — 뷰어·빈 pane 이면 null. null 은 NewTab 의
 *  "워크스페이스 rootPath" 기본값과 같은 뜻이라 그대로 넘길 수 있다. 새 터미널 탭·분할이
 *  그 pane 의 셸이 있는 곳에서 열리게 하는 해석은 코어가 아니라 여기서 한다 — 코어의
 *  `cwd: None → root_path` 계약과 그 테스트를 건드리지 않는 쪽이 가벼워서다. */
export function paneTerminalCwd(pane: Pane | undefined): string | null {
  const active = pane?.activeTab ?? null;
  const tab = active === null ? undefined : pane?.tabs.find((t) => t.id === active);
  return tab !== undefined && tab.kind.type === "terminal" ? tab.kind.cwd : null;
}

/** 활성 워크스페이스 해석 — 없으면 null (main.ts 상태 라인과 공유). */
export function activeWorkspace(snapshot: StateSnapshot): Workspace | null {
  return snapshot.state.workspaces.find((w) => w.id === snapshot.state.activeWorkspace) ?? null;
}

/** `Ctrl+Shift+N` 의 경로 해석 (순수) — 활성 pane 의 터미널 cwd, 아니면 워크스페이스
 *  rootPath. 둘 다 없으면 null — 글루가 에러로 표면화한다. */
export function activeTerminalCwd(ws: Workspace): string | null {
  return paneTerminalCwd(ws.panes[String(ws.activePane)]) ?? ws.rootPath;
}

/** 리눅스 경로의 마지막 세그먼트 — 새 워크스페이스 기본 이름 (글루
 *  `commands.rs::folder_name` 의 프론트 짝, 루트는 "/" 그대로). */
export function pathBasename(path: string): string {
  const segments = path.split("/").filter((s) => s.length > 0);
  return segments.length > 0 ? segments[segments.length - 1] : "/";
}

/** Windows 경로의 마지막 세그먼트 — `\` 와 `/` 를 모두 구분자로 본다. 드라이브 루트(`C:\`)는
 *  `C:` 다. PowerShell 모드 전용이다: WSL 의 리눅스 경로에서는 `\` 도 파일 이름의 글자다. */
export function windowsPathBasename(path: string): string {
  const segments = path.split(/[\\/]/).filter((s) => s.length > 0);
  return segments.length > 0 ? segments[segments.length - 1] : path;
}

/** 현재 폴더로 새 워크스페이스를 만들 때의 `createWorkspace` 인자 (main.ts 글루가 그대로 보낸다).
 *  `/mnt` 거부는 WSL 파일 시스템 규칙이라 macOS 와 PowerShell 모드에는 적용하지 않는다.
 *  distro 는 WSL 리눅스 경로에만 붙고, PowerShell 모드 경로는 드라이브 경로라 null 이다.
 *  PowerShell 모드는 드라이브 경로가 아니면 거부한다: 탭 스폰은 드라이브 경로만 작업 폴더로 넘기므로
 *  받아들이면 워크스페이스가 조용히 홈에서 열린다 (백엔드 폴더 선택과 같은 규칙·문구). */
export function currentFolderWorkspace(
  cwd: string,
  wslDistro: string | null,
  host: { mac: boolean; powershell: boolean },
): { name: string; rootPath: string; distro: string | null } | { error: string } {
  if (host.powershell && !/^[A-Za-z]:\\/.test(cwd)) {
    return {
      error: `PowerShell mode needs a folder on a drive letter; map the network folder to a drive first: ${cwd}`,
    };
  }
  if (!host.mac && !host.powershell && (cwd === "/mnt" || cwd.startsWith("/mnt/"))) {
    return {
      error:
        "cannot create a workspace under /mnt: Windows drives are data-only — cd into the WSL filesystem first",
    };
  }
  return {
    name: host.powershell ? windowsPathBasename(cwd) : pathBasename(cwd),
    rootPath: cwd,
    distro: host.mac || host.powershell ? null : wslDistro,
  };
}

/** keydown → 액션. 가로채기 목록에 없는 조합은 전부 null 이고, 그때 글루는
 *  이벤트에 손대지 않는다 (터미널로 그대로 흘려보낸다). */
export function keyAction(spec: KeySpec, mac = IS_MAC): KeyAction | null {
  return mac ? macKeyAction(spec) : windowsKeyAction(spec);
}

function windowsKeyAction(spec: KeySpec): KeyAction | null {
  if (spec.meta) return null;
  // 한글 입력 중의 조합 키가 이동으로 오판돼 조합을 깨뜨리면 안 된다.
  if (spec.isComposing) return null;
  if (spec.ctrl && !spec.alt && spec.key === "Tab") {
    return { type: "cycleTab", delta: spec.shift ? -1 : 1 };
  }
  if (spec.alt && spec.ctrl !== spec.shift) {
    const dir = ARROW_DIRS[spec.key];
    if (dir !== undefined) return { type: "focusPane", dir };
  }
  if ((spec.ctrl !== spec.alt) && spec.shift) {
    // Shift 가 눌린 keydown 의 key 는 대문자라 소문자로 접어 비교한다. 표에 없는
    // 조합(`Ctrl+Shift+C`/`V` 복사·붙여넣기, `Ctrl+Shift+R` 리로드)은 여기서
    // 걸리지 않고 각자의 소유자에게 그대로 흘러간다.
    const letter = spec.key.toLowerCase();
    if (spec.alt && letter === "d") return { type: "splitPaneAuto" };
    if (spec.alt && letter === "r") return { type: "reopenClosedTab" };
    // 대기 탭 이동은 Alt+Shift 만이다. CTRL_SHIFT_KEYS 에 넣으면 Ctrl+Shift 별칭까지 붙으므로
    // 여기서 alt 로 한정하고, Ctrl+Shift+U 는 터미널로 보낸다.
    if (spec.alt && letter === "u") return { type: "nextNeedsInputTab" };
    if (spec.alt && letter === "i") return { type: "toggleInbox" };
    if (spec.alt && letter === "z") return { type: "togglePaneMaximize" };
    if (spec.alt && letter === "l") return { type: "lastUsedTab" };
    // 찾기도 같은 이유로 Alt+Shift 만 받는다. Ctrl+Shift+F 는 터미널(PTY) 몫이다.
    if (spec.alt && letter === "f") return { type: "toggleTerminalSearch" };
    // 안내 창도 Alt+Shift 만 받는다. `?` 는 같은 `/` 키를 Shift 로 누른 결과다.
    if (spec.alt && (letter === "/" || letter === "?")) return { type: "toggleShortcutHelp" };
    if (spec.ctrl && letter === "d") return { type: "splitPane", direction: "vertical" };
    for (const def of Object.values(CTRL_SHIFT_KEYS)) {
      if (def.letter === letter || def.shifted === letter) return def.action();
    }
  }
  // 터미널 줌 3키 — plain Ctrl 계열이다 (파일 상단 "줌 3키의 예외" 참조).
  // `+` 는 US 배열에서 `Shift+=` 로 오므로 확대만 shift 를 허용한다: 사용자는
  // `Ctrl` 을 쥔 채 `+` 라고 적힌 키를 누르지, `=` 를 누른다고 생각하지 않는다.
  // 축소·리셋은 shift 없이만 받는다 (`Ctrl+Shift+-` 의 `_`, `Ctrl+Shift+0` 의 `)`
  // 는 판정 대상이 아니고 그대로 터미널로 간다).
  if (spec.ctrl && !spec.alt) {
    if (spec.key === "+") return { type: "zoom", delta: 1 };
    if (!spec.shift) {
      if (spec.key === "=") return { type: "zoom", delta: 1 };
      if (spec.key === "-") return { type: "zoom", delta: -1 };
      if (spec.key === "0") return { type: "zoomReset" };
    }
  }
  // 여기부터는 shift 변형을 받지 않는다 (파일 상단 shift 규약).
  if (spec.shift) return null;
  // F2 = 활성 워크스페이스 이름 변경 (무수식 — 파일 상단의 트레이드오프 참조).
  if (spec.key === "F2" && !spec.ctrl && !spec.alt) {
    return { type: "renameWorkspace" };
  }
  if ((spec.ctrl !== spec.alt) && DIGIT_KEY.test(spec.key)) {
    return { type: "switchWorkspace", ordinal: Number(spec.key) };
  }
  return null;
}

/** pane 의 화면 기하 — DOMRect 의 구조적 부분집합. workspace-view 가
 *  getBoundingClientRect 로 채운다 (레이아웃 트리 대신 실측을 쓰는 이유는
 *  paneRects() 주석 참조). */
export interface PaneRect {
  pane: PaneId;
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 방향 이동 대상 — from 중심을 기준으로 그 방향 반평면에 중심이 있는 pane 중
 *  중심 간 유클리드 거리가 최소인 것. 후보가 없거나(가장자리 pane·단일 pane)
 *  from 이 목록에 없으면 null 이고, 글루는 조용한 no-op 으로 끝낸다.
 *
 *  반평면 판정은 엄격 부등호다 — 중심 좌표가 같은 pane 은 그 방향의 후보가
 *  아니다. 거리 동률은 목록에서 먼저 나온 pane 이 이긴다 (렌더 순서 = 문서 순서). */
export function paneInDirection(
  rects: PaneRect[],
  from: PaneId,
  dir: PaneDirection,
): PaneId | null {
  const origin = rects.find((r) => r.pane === from);
  if (origin === undefined) return null;
  const ox = origin.x + origin.w / 2;
  const oy = origin.y + origin.h / 2;
  let best: PaneId | null = null;
  let bestDist = Infinity;
  for (const r of rects) {
    if (r.pane === from) continue;
    const cx = r.x + r.w / 2;
    const cy = r.y + r.h / 2;
    const inDir =
      dir === "left" ? cx < ox : dir === "right" ? cx > ox : dir === "up" ? cy < oy : cy > oy;
    if (!inDir) continue;
    const dist = Math.hypot(cx - ox, cy - oy);
    if (dist < bestDist) {
      bestDist = dist;
      best = r.pane;
    }
  }
  return best;
}

/** 1-based ordinal → 워크스페이스 id. 사이드바 카드 순서 = `state.workspaces`
 *  배열 순서라 인덱싱으로 충분하다. 범위를 벗어나면 null (조용한 no-op). */
export function workspaceAtOrdinal(
  workspaces: WorkspaceId[],
  ordinal: number,
): WorkspaceId | null {
  const found = workspaces[ordinal - 1];
  return found === undefined ? null : found;
}

/** 탭 순환 대상 — tabs 는 pane 의 탭 순서, active 는 그 pane 의 활성 탭.
 *  끝에서 순환하고, 탭이 0~1개거나 active 가 목록에 없으면 null (no-op). */
export function nextTab(tabs: TabId[], active: TabId | null, delta: 1 | -1): TabId | null {
  return cycle(tabs, active, delta);
}

/** 워크스페이스 순환 대상 (`Ctrl+Shift+[` / `]`) — workspaces 는 사이드바 순서,
 *  active 는 현재 활성 워크스페이스. 탭 순환과 같은 규칙이다: 끝에서 순환하고,
 *  워크스페이스가 0~1개거나 active 가 목록에 없으면 null (조용한 no-op — 하나뿐인
 *  워크스페이스로 "전환"해 무변경 revision 을 만들지 않는다). */
export function nextWorkspace(
  workspaces: WorkspaceId[],
  active: WorkspaceId | null,
  delta: 1 | -1,
): WorkspaceId | null {
  return cycle(workspaces, active, delta);
}

/** 안정 ID 목록의 순환 이웃 — nextTab·nextWorkspace 공통 구현 (같은 규칙이
 *  두 벌로 갈라지지 않게 한다). */
function cycle(ids: number[], active: number | null, delta: 1 | -1): number | null {
  if (ids.length < 2 || active === null) return null;
  const idx = ids.indexOf(active);
  if (idx < 0) return null;
  return ids[(idx + delta + ids.length) % ids.length];
}
