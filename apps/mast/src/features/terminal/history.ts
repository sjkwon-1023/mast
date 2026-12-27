import type { Terminal } from "@xterm/xterm";
import { LIVE_ROWS, type ReadPage } from "../../shared/history";
import { HistoryView } from "../../shared/history-view";
import { IS_MAC } from "../../shared/platform";
import { copyTerminalSelection, isCopySelectionKey, macTerminalKeyAction } from "./interaction";

// xterm 6 의 스크롤바는 .xterm-viewport 밖의 SmoothScrollableElement 막대다.
export const XTERM_SCROLLBAR = ".xterm-scrollable-element > .scrollbar";

// 마우스로 본문을 선택하면 xterm 입력칸이 포커스를 잃는다. 포커스를 되돌릴 때
// Chromium이 지우는 브라우저 선택도 함께 복구한다.
function focusAfterDrag(view: HTMLElement, term: Terminal): void {
  view.onmousedown = () => {
    document.addEventListener("mouseup", () => {
      if (!view.isConnected) return;
      const selection = window.getSelection();
      const range = selection?.rangeCount && !selection.isCollapsed ? selection.getRangeAt(0) : null;
      term.focus();
      if (selection && range && view.contains(range.commonAncestorContainer)) {
        selection.removeAllRanges();
        selection.addRange(range);
      }
    }, { once: true });
  };
}

export class TerminalHistory extends HistoryView {
  truncated = true;
  private sinceClear: number | null = null;
  private cutoff = 0;

  constructor(
    private readonly term: Terminal,
    private readonly root: HTMLElement,
    private readonly read: ReadPage,
    showError: (message: string) => void = console.error,
    bindLinks?: (view: HTMLElement) => void,
  ) {
    super({
      root,
      read,
      theme: term.options.theme,
      opened: view => {
        focusAfterDrag(view, term);
        bindLinks?.(view);
      },
      liveRows: () => term.buffer.normal.baseY,
      live: behind => term.scrollToLine(Math.max(0, term.buffer.normal.baseY - behind)),
      error: error => showError("Cannot load earlier output: " + String(error)),
    });
    term.parser.registerEscHandler({ final: "c" }, () => {
      this.close();
      return false;
    });
    this.font();
    root.addEventListener("pointerup", event => {
      if (event.button === 0 && (event.target as Element).closest(XTERM_SCROLLBAR + ".vertical") && this.atTop())
        this.older();
    }, true);
    root.addEventListener("wheel", ev => {
      if (ev.deltaY < 0 && !this.active && this.atTop()) this.older();
    }, { passive: true });
  }

  font(): void {
    const { fontSize, fontFamily } = this.term.options;
    this.remeasure(() => this.root.style.setProperty("--history-font", fontSize + "px/1 " + fontFamily));
  }

  // 화면을 읽는 중에만 위치를 잡는다. xterm이 행을 밀어낼 때까지는 자체 스크롤을 따른다.
  rememberReading() {
    const b = this.term.buffer.active;
    if (b.type !== "normal" || b.viewportY === b.baseY || this.active || this.row !== null
      || this.term.modes.mouseTrackingMode !== "none") return;
    const generation = this.generation;
    const row = Math.max(0, (this.liveEnd ?? 0) - b.baseY) + b.viewportY;
    return (visible: boolean) => {
      if (generation !== this.generation || b.viewportY !== 0 || !b.baseY
        || (this.liveEnd ?? 0) - b.baseY <= row || this.term.buffer.active.type !== "normal"
        || this.term.modes.mouseTrackingMode !== "none") return;
      if (visible) void this.go(row);
      else this.hide(row);
    };
  }

  // ⌘K로 커서가 첫 행에 오면 공유 화면과 한동안 높이가 다르다. 처음으로 밀려난
  // 로컬 행 수를 세서 기준을 잡는다. 한 번의 write에서 512행을 넘을 수도 있다.
  onScroll(): void {
    if (this.sinceClear === null || this.term.buffer.active.type !== "normal") return;
    const y = this.term.buffer.normal.baseY;
    this.sinceClear = y === LIVE_ROWS ? Math.max(y, this.sinceClear + 1) : y;
  }

  override output(end?: number): void {
    super.output(end || undefined);
    if (end && this.sinceClear) {
      this.cutoff = Math.max(0, end - this.sinceClear);
      this.sinceClear = null;
    }
  }

  private clear(): void {
    this.close();
    this.term.clear();
    this.sinceClear = 0;
    this.truncated = false;
    this.host.read = async at => {
      if (this.sinceClear !== null) return null;
      const row = at < 0 ? this.liveEnd! + at : at;
      const page = await this.read(Math.max(this.cutoff, row));
      if (!page || page.total <= this.cutoff) return null;
      page.first = Math.max(page.first, this.cutoff);
      return page;
    };
  }

  get fits(): boolean {
    // 좁힌 pane을 다시 넓히면 xterm의 줄 수가 줄어도 파일에 더 오래된 행이 남는다.
    const live = this.term.buffer.normal.baseY;
    return this.sinceClear !== null
      || (!this.truncated && live < LIVE_ROWS && (this.liveEnd ?? 0) <= live + this.cutoff);
  }

  override key(key: string): boolean {
    if (key === "Home" && !this.active && this.fits) {
      this.term.scrollToTop();
      return true;
    }
    return super.key(key);
  }

  atTop(): boolean {
    const buffer = this.term.buffer.active;
    return buffer.type === "normal" && buffer.viewportY === 0
      && !this.fits && this.term.modes.mouseTrackingMode === "none";
  }

  handleKey(ev: KeyboardEvent): boolean {
    const { key, ctrlKey, metaKey, shiftKey, altKey } = ev;
    const plain = !altKey && !metaKey && !ctrlKey;
    if (ctrlKey && !shiftKey && !altKey && !metaKey && (key === "Home" || key === "End")
      && this.term.buffer.active.type === "normal" && this.term.modes.mouseTrackingMode === "none")
      return this.key(key);
    if (this.active) {
      if (plain && (!shiftKey || !IS_MAC) && this.key(key)) return true;
      if (isCopySelectionKey(ev, true)) {
        const selection = window.getSelection();
        if (selection && !selection.isCollapsed && this.root.contains(selection.anchorNode)) {
          void copyTerminalSelection(selection);
          return true;
        }
      }
      if (["Shift", "Control", "Alt", "Meta", "AltGraph"].includes(key)) return false;
      this.live();
    }
    if (!IS_MAC) {
      if (plain && shiftKey && key === "PageUp" && this.atTop()) {
        this.older(this.term.rows);
        return true;
      }
      return false;
    }
    const mac = macTerminalKeyAction(ev, {
      normalBuffer: this.term.buffer.active.type === "normal",
      mouseTracking: this.term.modes.mouseTrackingMode !== "none",
    });
    if (!mac) return false;
    if (mac.type === "scroll") {
      if (mac.to === "pageUp" && this.atTop()) this.older(this.term.rows);
      else if (mac.to === "pageUp") this.term.scrollPages(-1);
      else if (mac.to === "pageDown") this.term.scrollPages(1);
      else this.key(key);
    } else if (this.term.options.disableStdin) return false;
    else if (mac.type === "clear") this.clear();
    else this.term.input(mac.data, true);
    return true;
  }
}
