import type { HistoryPage } from "./history";
import type { ITheme } from "@xterm/xterm";
import { DARK_THEME } from "./terminal-theme";

const COLORS = [
  "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
  "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite",
] as const;

function indexedColor(theme: ITheme, n: number): string {
  if (n < 16) return theme[COLORS[n]] ?? "";
  if (n >= 232) return "rgb(" + Array(3).fill(8 + 10 * (n - 232)).join(",") + ")";
  const level = (shift: number) => [0, 95, 135, 175, 215, 255][Math.floor((n - 16) / shift) % 6];
  return "rgb(" + [level(36), level(6), level(1)].join(",") + ")";
}

// vt100의 write_formatted_basic이 만든 SGR만 해석한다. 원본 터미널 명령이나 HTML은 실행하지 않는다.
class Rendition {
  constructor(private theme: ITheme) {}

  private fg = "";
  private bg = "";
  private inverse = false;
  private intensity = 0;
  private italic = false;
  private underline = false;

  private apply(params: number[]): void {
    for (let i = 0; i < params.length; i++) {
      const code = params[i];
      if (code === 0) {
        this.fg = this.bg = "";
        this.intensity = 0;
        this.italic = this.underline = this.inverse = false;
      } else if (code === 1 || code === 2 || code === 22) this.intensity = code === 22 ? 0 : code;
      else if (code === 3 || code === 23) this.italic = code === 3;
      else if (code === 4 || code === 24) this.underline = code === 4;
      else if (code === 7 || code === 27) this.inverse = code === 7;
      else if (code === 38 || code === 48) {
        const rgb = params[++i] === 2;
        const color = rgb ? "rgb(" + params.slice(i + 1, i + 4).join(",") + ")" : indexedColor(this.theme, params[i + 1]);
        i += rgb ? 3 : 1;
        if (code === 38) this.fg = color;
        else this.bg = color;
      } else if (code >= 30 && code <= 37) this.fg = indexedColor(this.theme, code - 30);
      else if (code >= 40 && code <= 47) this.bg = indexedColor(this.theme, code - 40);
      else if (code >= 90 && code <= 97) this.fg = indexedColor(this.theme, code - 82);
      else if (code >= 100 && code <= 107) this.bg = indexedColor(this.theme, code - 92);
      else if (code === 39) this.fg = "";
      else if (code === 49) this.bg = "";
    }
  }

  write(row: HTMLElement, data: string): void {
    if (!data.includes("\x1b")) return this.append(row, data);
    let start = 0;
    for (const match of data.matchAll(/\x1b\[([\d;]*)m/g)) {
      this.append(row, data.slice(start, match.index));
      this.apply(match[1].split(";").map(Number));
      start = match.index! + match[0].length;
    }
    this.append(row, data.slice(start));
  }

  private append(row: HTMLElement, text: string): void {
    if (!text) return;
    if (!this.fg && !this.bg && !this.inverse && !this.intensity && !this.italic && !this.underline) {
      row.append(text);
      return;
    }
    const span = document.createElement("span");
    span.style.color = this.inverse ? this.bg || "var(--bg)" : this.fg;
    span.style.backgroundColor = this.inverse ? this.fg || "var(--fg)" : this.bg;
    if (this.intensity === 1) span.style.fontWeight = "bold";
    if (this.intensity === 2) span.style.opacity = "0.6";
    if (this.italic) span.style.fontStyle = "italic";
    if (this.underline) span.style.textDecoration = "underline";
    span.textContent = text;
    row.append(span);
  }
}

export function historyRows(page: HistoryPage, theme = DARK_THEME): HTMLElement[] {
  const style = new Rendition(theme);
  const lines = page.data.split("\r", 129);
  if (lines.length > 128) throw new Error("Too many rows in history page");
  return lines.map((raw, i) => {
    const row = document.createElement("span");
    if (raw.startsWith("\n")) row.className = "hard-break";
    style.write(row, raw.replace(/^\n/, ""));
    row.dataset.row = String(page.start + i);
    return row;
  });
}

// 색이 바뀌거나 자동 줄바꿈된 글자를 검색과 링크에서 같은 문자열로 다룬다.
export function historyRange(row: Element, skip: number, length: number): Range | undefined {
  const walker = document.createTreeWalker(row.parentElement!, NodeFilter.SHOW_TEXT);
  walker.currentNode = row;
  const range = document.createRange();
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const n = node.textContent!.length;
    if (skip >= n) {
      skip -= n;
      continue;
    }
    if (range.collapsed) range.setStart(node, skip);
    if (length <= n - skip) {
      range.setEnd(node, skip + length);
      return range;
    }
    length -= n - skip;
    skip = 0;
    range.setEnd(node, n);
  }
}
