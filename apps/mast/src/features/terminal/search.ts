// 검색 모듈과 애드온은 찾기 줄을 처음 열 때만 불러온다.
import type { HistoryView } from "../../shared/history-view";
import { findHistory, selectMatch, type Match } from "./history-search";
import { SearchAddon } from "@xterm/addon-search";
import type { Terminal } from "@xterm/xterm";

export interface TerminalSearchBar {
  /** 찾기 줄을 닫고 일치 표시와 애드온을 해제한다. restoreFocus 면 onClosed 를 받은 쪽이 터미널로 포커스를 돌린다. */
  close(restoreFocus: boolean): void;
  /** 찾기 입력칸에 포커스를 준다. */
  focus(): void;
}

/** host 의 맨 끝에 찾기 줄을 붙이고 입력칸에 포커스를 준다. 찾기 줄은 host 를 키우지 않는다 (absolute). */
export function openTerminalSearch(
  term: Terminal,
  host: HTMLElement,
  onClosed: (restoreFocus: boolean) => void,
  history?: HistoryView,
): TerminalSearchBar {
  const addon = new SearchAddon();
  term.loadAddon(addon);

  const bar = document.createElement("div");
  bar.className = "term-search";
  bar.setAttribute("role", "search");

  const input = document.createElement("input");
  input.type = "text";
  input.className = "term-search-input";
  input.spellcheck = false;
  input.autocomplete = "off";
  input.setAttribute("aria-label", "Find in terminal");

  const status = document.createElement("span");
  status.className = "term-search-status";
  status.setAttribute("aria-live", "polite");

  bar.append(input, status);
  host.append(bar);

  let lastQuery = "";
  let previous: Match | null = null;
  let mark: Range | undefined;
  const clearMatch = () => {
    const selection = window.getSelection();
    if (mark && selection?.rangeCount && selection.getRangeAt(0) === mark) selection.removeAllRanges();
    mark = undefined;
    previous = null;
  };
  let generation = 0;
  const find = async (down: boolean): Promise<void> => {
    const current = ++generation;
    const query = input.value;
    const cancelled = () => generation !== current || query !== input.value;
    if (query !== lastQuery) {
      lastQuery = query;
      clearMatch();
      term.clearSelection();
    }
    status.textContent = "";
    if (!query) return;
    const old = term.getSelectionPosition()?.start;
    const found = down ? addon.findNext(query) : addon.findPrevious(query);
    const hit = term.getSelectionPosition()?.start;
    const wrapped = old && hit && (hit.y - old.y || hit.x - old.x) * (down ? 1 : -1) <= 0;
    // 애드온이 실시간 버퍼 끝에서 반대편으로 돌아갈 때 그 사이의 파일을 먼저 찾는다.
    if (history && term.buffer.active.type === "normal" && (previous || !found || wrapped || (down && !old))) {
      status.textContent = "…";
      try {
        const scan = (cursor: Match | null) =>
          findHistory(history, term.buffer.normal, query, down, cursor, cancelled);
        let match = await scan(previous);
        if (!match && previous && !found && !cancelled()) match = await scan(null);
        if (cancelled()) return;
        if (match) {
          term.clearSelection();
          await history.go(match.row, { cancelled });
          if (cancelled()) return;
          mark = selectMatch(host, match, query.length);
          previous = match;
          status.textContent = "";
          return;
        }
      } catch (error) {
        if (!cancelled()) {
          status.textContent = "Search failed";
          history.host.error(error);
        }
        return;
      }
    }
    clearMatch();
    if (found) history?.close();
    status.textContent = found ? "" : "No matches";
  };

  const onKeyDown = (ev: KeyboardEvent): void => {
    // 한글 조합 중의 Enter·Esc 는 입력기 몫이다.
    if (ev.isComposing) return;
    if (ev.key === "Enter") {
      ev.preventDefault();
      ev.stopPropagation();
      void find(ev.shiftKey);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      close(true);
    }
  };
  input.addEventListener("keydown", onKeyDown);

  const close = (restoreFocus: boolean): void => {
    // addon.dispose 는 일치 장식만 지운다. 일치 표시인 선택은 터미널에 남아 있으므로 따로 지운다.
    generation++;
    clearMatch();
    term.clearSelection();
    addon.dispose();
    bar.remove();
    onClosed(restoreFocus);
  };

  input.focus();
  return { close, focus: () => input.focus() };
}
