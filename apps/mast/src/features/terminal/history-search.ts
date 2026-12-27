import type { IBuffer } from "@xterm/xterm";
import { historyRange } from "../../shared/history-rows";
import type { HistoryView } from "../../shared/history-view";

export interface Match {
  row: number;
  column: number;
}

// 검색할 때만 한 장씩 읽는다. 자동으로 접힌 글자가 페이지 경계에 걸릴 수 있어 양끝 일부만 이어 붙인다.
export async function findHistory(
  history: HistoryView, buffer: IBuffer, query: string, down: boolean, cursor: Match | null, cancelled: () => boolean,
): Promise<Match | null> {
  const needle = query.toLowerCase();
  const live = buffer.baseY;
  const limit = (history.liveEnd ?? 0) - live;
  if (limit <= 0) return null;
  let at = cursor?.row ?? (down ? 0 : limit - 1);
  // 파일을 기다리는 동안 첫 행이 밀려날 수 있어 경계에 걸칠 글자만 먼저 읽는다.
  let tail = "";
  for (let y = 0; live && tail.length < needle.length - 1; y++) {
    const line = buffer.getLine(y);
    if (!line?.isWrapped) break;
    tail += line.translateToString(true);
  }
  let edge: string[] = [];
  while (!cancelled()) {
    const page = await history.host.read(at);
    if (!page || cancelled()) break;
    const first = Math.max(page.first, page.start);
    if (first >= limit) break;
    const rows = page.data.replace(/\x1b\[[\d;]*m/g, "").split("\r").slice(first - page.start, limit - page.start);
    const next = first + rows.length;
    if (next === limit && tail) rows[rows.length - 1] += tail.slice(0, needle.length - 1);
    const start = first - (down ? edge.length : 0);
    const parts = down ? edge.concat(rows) : rows.concat(edge);
    const text = parts.join("").toLowerCase();
    const carry = edge.join("").length;
    let index = down ? Math.max(0, carry - needle.length + 1) : text.length - carry - 1;
    if (cursor && cursor.row >= start && cursor.row < start + parts.length) {
      const i = cursor.row - start;
      const from = parts.slice(0, i).join("").length + Number(parts[i].startsWith("\n")) + cursor.column
        + (down ? needle.length : -1);
      index = down ? Math.max(index, from) : Math.min(index, from);
    }
    let pos = down ? text.indexOf(needle, index) : index < 0 ? -1 : text.lastIndexOf(needle, index);
    for (let i = 0; pos >= 0 && i < parts.length; i++) {
      const part = parts[i];
      if (pos < part.length) return { row: start + i, column: pos - Number(part.startsWith("\n")) };
      pos -= part.length;
    }
    if (down ? next >= limit : page.start <= page.first) break;
    at = down ? next : page.start - 1;
    edge = [];
    let remaining = needle.length - 1;
    for (let i = down ? parts.length - 1 : 0; remaining > 0 && parts[i] !== undefined; i += down ? -1 : 1) {
      const part = parts[i];
      if (!down && part.startsWith("\n")) break;
      edge.push(part);
      remaining -= part.length;
      if (down && part.startsWith("\n")) break;
    }
    if (down) edge.reverse();
  }
  return null;
}

export function selectMatch(root: HTMLElement, match: Match, length: number): Range | undefined {
  const row = root.querySelector('[data-row="' + match.row + '"]');
  if (!row) return;
  const range = historyRange(row, match.column, length);
  const selection = window.getSelection();
  if (range && selection) {
    selection.removeAllRanges();
    selection.addRange(range);
    return range;
  }
}
