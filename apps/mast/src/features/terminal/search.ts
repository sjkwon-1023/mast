// 터미널 찾기 줄 (Alt+Shift+F · ⌘F). 첫 열기 때만 view.ts 가 동적으로 읽는다 — 진입 청크에 애드온이 실리지 않는다.
//
// 찾기는 Enter 를 누를 때만 실행한다. 일치는 터미널 선택 하나로만 보인다: decorations 는 xterm 의
// allowProposedApi 를 요구하므로 쓰지 않는다. 닫으면 선택을 지우고 애드온을 dispose 해 리스너와 줄 캐시를 놓는다.
// 찾기 줄의 입력은 xterm 의 textarea 가 아니라 이 입력칸이 받으므로 검색어는 PTY 로 가지 않는다.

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

  // 찾기는 항상 대소문자 무시 literal 이다 (addon 기본값). 검색어가 비면 상태만 비운다.
  // Enter 는 가장 최근 출력에서 위(오래된 쪽)로, Shift+Enter 는 아래(최근 쪽)로 찾는다. 끝에서는 반대편으로 돈다.
  // 검색어가 바뀐 Enter 는 옛 선택에서 이어 찾지 않도록 선택을 먼저 지운다. 선택이 없으면 애드온은 Enter 에 버퍼 끝,
  // Shift+Enter 에 처음부터 찾는다.
  let lastQuery = "";
  const find = (downward: boolean): void => {
    const query = input.value;
    if (query.length === 0) {
      lastQuery = "";
      status.textContent = "";
      return;
    }
    if (query !== lastQuery) {
      lastQuery = query;
      term.clearSelection();
    }
    const found = downward ? addon.findNext(query) : addon.findPrevious(query);
    status.textContent = found ? "" : "No matches";
  };

  const onKeyDown = (ev: KeyboardEvent): void => {
    // 한글 조합 중의 Enter·Esc 는 입력기 몫이다.
    if (ev.isComposing) return;
    if (ev.key === "Enter") {
      ev.preventDefault();
      ev.stopPropagation();
      find(ev.shiftKey);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      close(true);
    }
  };
  input.addEventListener("keydown", onKeyDown);

  const close = (restoreFocus: boolean): void => {
    // addon.dispose 는 일치 장식만 지운다. 일치 표시인 선택은 터미널에 남아 있으므로 따로 지운다.
    term.clearSelection();
    addon.dispose();
    bar.remove();
    onClosed(restoreFocus);
  };

  input.focus();
  return { close, focus: () => input.focus() };
}
