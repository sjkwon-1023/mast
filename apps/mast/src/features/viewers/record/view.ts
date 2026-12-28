// 셸이 끝난 탭을 표시할 때만 마운트한다. 마지막 화면은 기존 기록에서 복원하고,
// 같은 앱 실행 중에는 그보다 오래된 출력도 임시 파일에서 읽는다.
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";

import { TerminalHistory } from "../../terminal/history";
import { readHistoryPage, readTabRecord } from "../../../infrastructure/backend";
import {
  copyTerminalSelection,
  isCopySelectionKey,
  keepColumnSelectCursorOffKeys,
} from "../../terminal/interaction";
import { registerTerminalFontTarget, terminalViewOptions, unregisterTerminalFontTarget } from "../../terminal/settings";
import type { TerminalFontTarget } from "../../terminal/settings";
import type { ViewerKind, ViewerView } from "../viewer-view";
import type { TabId } from "../../../shared/types";

/** 기록이 없는 탭에 그리는 안내 (영어 UI 텍스트). 빈 화면만 남기면 "읽기에
 *  실패한 것"과 구분되지 않는다 — 기록이 비어 있는 것은 정상 경로다(셸이 아무
 *  것도 출력하지 않고 끝났거나, 파일이 이미 정리됐다). */
export const EMPTY_RECORD_NOTICE = "no screen was recorded for this tab\r\n";

/** 기록 바이트 → 터미널. 뷰에서 떼어낸 **순수 함수**이고 xterm 의 write 만
 *  요구한다 — 라이브러리 인스턴스와 콜백 사이의 배선은 스텁만으로 검증되지 않아
 *  실제 headless 인스턴스로도 잠근다.
 *
 *  바이트는 **Uint8Array 로** 넘긴다: 기록은 UTF-8 로 디코드되지 않는 바이트를
 *  담을 수 있고(부분 시퀀스가 replay 창 경계에서 잘린다), 문자열로 바꾸면 그
 *  자리에 U+FFFD 가 박힌 채 xterm 에 들어간다. */
export function writeRecord(
  term: { write(data: Uint8Array | string): void },
  body: Uint8Array,
): void {
  if (body.byteLength === 0) {
    term.write(EMPTY_RECORD_NOTICE);
    return;
  }
  term.write(body);
}

export class RecordView implements ViewerView, TerminalFontTarget {
  readonly root: HTMLDivElement;
  private readonly term: Terminal;
  private readonly fitAddon: FitAddon;
  private readonly resizeObserver: ResizeObserver;
  private history?: TerminalHistory;
  private disposed = false;
  private fitScheduled = false;

  constructor(parent: HTMLElement, tab: TabId, showError: (message: string) => void = console.error) {
    this.root = document.createElement("div");
    this.root.className = "term-host";
    parent.appendChild(this.root);

    const { scrollback, fontSize, fontFamily, theme } = terminalViewOptions();
    this.term = new Terminal({
      scrollback,
      // 입력 경로 없음 — 붙어 있는 PTY 가 없으므로 타이핑이 갈 곳이 없다.
      // 선택은 xterm 기본 동작 그대로이고, 복사는 아래에서 따로 배선한다.
      disableStdin: true,
      fontSize,
      fontFamily,
      theme,
    });
    this.fitAddon = new FitAddon();
    this.term.loadAddon(this.fitAddon);
    this.term.open(this.root);
    this.fit();
    keepColumnSelectCursorOffKeys(this.term);

    // 복사 배선 — `disableStdin` 은 xterm 의 **전송**만 막고 keydown 처리는 막지
    // 않는다. `Ctrl+C` 는 여전히 xterm 안에서 cancel(preventDefault) 되므로,
    // 가로채지 않으면 브라우저 copy 이벤트가 발생하지 않아 아무 일도 일어나지
    // 않는다 — 죽은 에이전트의 마지막 화면을 읽고 퍼 가는 것이 이 표면의 용도라
    // 조용히 죽으면 안 된다. 판정·동작은 터미널 뷰와 공유한다 (shared/keys.ts 정본 표).
    this.term.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== "keydown") return true;
      if (this.history?.handleKey(ev)) {
        ev.preventDefault();
        return false;
      }
      if (!isCopySelectionKey(ev, this.term.hasSelection())) return true;
      ev.preventDefault();
      void copyTerminalSelection(this.term);
      return false;
    });

    this.resizeObserver = new ResizeObserver(() => this.scheduleFit());
    this.resizeObserver.observe(this.root);
    // 줌 대상 등록 — 해제는 dispose 가 짝으로 맡는다.
    registerTerminalFontTarget(this);

    void readTabRecord(tab).then(
      ({ body, paged }) => {
        if (this.disposed) return;
        if (paged) {
          this.history = new TerminalHistory(this.term, this.root, at => readHistoryPage({ tab }, at), showError);
        } else {
          // 재실행 후에는 마지막 1 MiB만 남으므로 그 안에서 최대 1만 행까지 읽는다.
          this.term.options.scrollback = 10_000;
        }
        writeRecord(this.term, body);
      },
      (err: unknown) => { if (!this.disposed) showError("Cannot read tab record: " + String(err)); },
    );
  }

  /** 줌 적용 (terminal/settings의 adjustFontSize/resetFontSize 가 부른다) — 셀 치수가
   *  바뀌므로 곧바로 refit 해 격자를 다시 잡는다. PTY 가 없어 resize 가 나갈 곳은
   *  없다. */
  setFontSize(size: number): void {
    if (this.disposed) return;
    this.term.options.fontSize = size;
    this.history?.font();
    this.scheduleFit();
  }

  /** 기록은 마운트된 동안 바뀌지 않는다 — 재시작이 성공하면 탭이 terminal 수명으로
   *  돌아가 이 뷰가 통째로 내려가고, 실패하면 기록이 그대로 남는다. 배너의 exit
   *  code·시각은 pane-view 가 스냅샷에서 직접 그린다. */
  update(_kind: ViewerKind): void {}

  /** 모델에 남길 스크롤 위치가 없다 (folderBrowser 와 같은 이유 — setViewerScroll
   *  을 보내면 kindMismatch 다). */
  flushScroll(): void {}

  focus(): void {
    this.term.focus();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    unregisterTerminalFontTarget(this);
    this.resizeObserver.disconnect();
    this.history?.close();
    this.term.dispose();
    this.root.remove();
  }

  /** fit 요청 — rAF 로 프레임당 1회 코얼레싱 (TerminalView.scheduleFit 과 같은 규약). */
  private scheduleFit(): void {
    if (this.fitScheduled) return;
    this.fitScheduled = true;
    requestAnimationFrame(() => {
      this.fitScheduled = false;
      if (!this.disposed) this.fit();
    });
  }

  private fit(): void {
    // 크기 0인 상태의 fit 은 잘못된 dims 를 잡는다 (TerminalView 와 같은 가드).
    if (this.root.clientWidth === 0 || this.root.clientHeight === 0) return;
    this.fitAddon.fit();
  }
}
