import type { ITheme } from "@xterm/xterm";
import type { HistoryPage, ReadPage } from "./history";
import { historyRows } from "./history-rows";
import "./history.css";

interface Block {
  start: number;
  end: number;
  rows: HTMLElement[];
}

function block(page: HistoryPage, theme?: ITheme): Block {
  const rows = historyRows(page, theme);
  const start = Math.max(page.first, page.start);
  if (start > page.start) rows.splice(0, start - page.start);
  return { start, end: start + rows.length, rows };
}

// 남은 행을 DOM에서 떼면 양 끝이 여전히 보이는 드래그 선택도 지워진다.
function render(view: HTMLElement, old: Block[], blocks: Block[]): void {
  for (const page of old) {
    if (blocks.includes(page)) continue;
    for (const row of page.rows) {
      if (row.previousSibling instanceof Text) row.previousSibling.remove();
      row.remove();
    }
  }
  if (view.firstChild instanceof Text) view.firstChild.remove();
  let next = view.firstChild;
  let first = true;
  for (const page of blocks) {
    for (const row of page.rows) {
      if (!first && row.className) {
        if (next instanceof Text) next = next.nextSibling;
        else view.insertBefore(document.createTextNode("\n"), next);
      }
      if (next === row) next = row.nextSibling;
      else view.insertBefore(row, next);
      first = false;
    }
  }
}

// 폰에서는 한 물리 행이 여러 줄이 될 수 있어 실제 화면 좌표로 찾는다.
export function visibleRow(lo: number, hi: number, y: number, top: (row: number) => number): number {
  while (lo + 1 < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (top(mid) <= y) lo = mid;
    else hi = mid;
  }
  return lo;
}

export interface HistoryHost {
  root: HTMLElement;
  read: ReadPage;
  theme?: ITheme;
  liveRows(): number;
  live(behind: number, delta: number): void;
  opened?(viewport: HTMLElement): void;
  error(error: unknown): void;
}

/** 화면 위로 더 올라갈 때만 붙인다. 현재 페이지와 앞뒤 한 장의 DOM만 유지한다. */
export class HistoryView {
  private viewport: HTMLDivElement | null = null;
  private blocks: Block[] = [];
  private center: Block | null = null;
  private hiddenRow: number | null = null;
  private first = 0;
  private total = 0;
  liveEnd?: number;
  protected generation = 0;
  private loading = false;
  private height = 1;
  private resize?: ResizeObserver;
  private anchor?: { line: HTMLElement; delta: number; width: number };
  private changed = false;

  constructor(readonly host: HistoryHost) {}

  get active(): boolean {
    return this.viewport !== null || this.loading;
  }

  get row(): number | null {
    return this.viewport ? this.position().row : this.hiddenRow;
  }

  hide(row = this.row): void {
    this.close();
    this.hiddenRow = row;
  }

  show(): void {
    if (this.hiddenRow !== null) void this.go(this.hiddenRow);
    this.hiddenRow = null;
  }

  output(historyEnd?: number): void {
    this.liveEnd = historyEnd;
    this.changed = true;
  }

  remeasure(apply: () => void): void {
    const position = this.viewport && this.position();
    apply();
    if (!this.viewport || !position) return;
    this.height = parseFloat(getComputedStyle(this.viewport).lineHeight) || this.height;
    void this.go(position.row, position);
  }

  close(): void {
    this.generation++;
    this.hiddenRow = null;
    this.loading = false;
    this.resize?.disconnect();
    this.resize = undefined;
    this.anchor = undefined;
    this.viewport?.remove();
    this.viewport = null;
    this.center = null;
    this.blocks = [];
  }

  live(behind = 0, delta = 0): void {
    this.close();
    this.host.live(behind, delta);
  }

  older(lines = 3): void {
    if (!this.active) void this.go(-this.host.liveRows() - lines);
  }

  key(key: string): boolean {
    if (key === "Home") void this.go(0);
    else if (key === "End" || (key === "Escape" && this.active)) this.live();
    else if (this.viewport && (key === "PageUp" || key === "PageDown")) {
      this.viewport.scrollTop += (key === "PageUp" ? -1 : 1) * this.viewport.clientHeight;
    } else return false;
    return true;
  }

  private mount(): HTMLDivElement {
    const node = document.createElement("div");
    node.className = "history-viewport";
    node.onscroll = () => this.update();
    this.host.root.append(node);
    this.host.opened?.(node);
    this.height = parseFloat(getComputedStyle(node).lineHeight) || 16;
    this.viewport = node;
    this.resize = new ResizeObserver(() => this.restoreWidth());
    this.resize.observe(node);
    return node;
  }

  // 폭이 바뀐 후에는 앞 행들이 이미 다시 접혀 있다. 마지막 스크롤 때의 행에서 복원한다.
  private restoreWidth(): void {
    const view = this.viewport;
    const saved = this.anchor;
    if (!view || !saved) return;
    const width = view.clientWidth;
    if (!width || width === saved.width) return;
    saved.width = width;
    const delta = Math.min(saved.delta, Math.max(0, saved.line.offsetHeight - this.height / 2 - 1));
    view.scrollTop = saved.line.offsetTop + delta;
  }

  private find(row: number): Block | undefined {
    return this.blocks.find(b => b.start <= row && row < b.end);
  }

  private async load(row: number): Promise<Block | null> {
    const cached = this.find(row);
    if (cached) return cached;
    const page = await this.host.read(row);
    return page ? block(page, this.host.theme) : null;
  }

  async go(at: number, options: { delta?: number; scrollTop?: number; cancelled?: () => boolean } = {}): Promise<void> {
    // 파싱이나 폴링을 기다리는 새 출력은 화면에 반영될 때까지 세지 않는다.
    if (at < 0 && this.liveEnd !== undefined) at = Math.max(0, this.liveEnd + at);
    const { delta = 0, scrollTop, cancelled } = options;
    const generation = ++this.generation;
    const stale = () => generation !== this.generation || cancelled?.();
    this.loading = true;
    try {
      let { first, total } = this;
      let center = this.find(at);
      if (!center || at === 0 || this.changed) {
        this.changed = false;
        const page = await this.host.read(at);
        if (stale()) return;
        if (!page) return this.live(this.host.liveRows());
        first = page.first;
        total = this.liveEnd ?? page.total;
        if (total - first <= this.host.liveRows()) return this.live(this.host.liveRows());
        const grew = center?.end === this.total && total > this.total;
        if (!center || grew || center.start !== Math.max(page.first, page.start)) center = block(page, this.host.theme);
      }
      const row = Math.max(first, Math.min(total - 1, at < 0 ? total + at : at));
      if (total - row <= this.host.liveRows()) return this.live(total - row, delta);
      const [before, after] = await Promise.all([
        center.start > first ? this.load(center.start - 1) : null,
        center.end < total ? this.load(center.end) : null,
      ]);
      if (stale()) return;
      const view = this.viewport ?? this.mount();
      // 원격에서 이웃 페이지를 기다리는 동안 스크롤한 거리도 이어 간다.
      const moved = scrollTop === undefined ? 0 : view.scrollTop - scrollTop;
      this.first = first;
      this.total = total;
      this.center = center;
      // 이웃을 읽는 사이 파일이 교체되면 겹치거나 건너뛴 페이지를 붙이지 않는다.
      const blocks = [center];
      if (before?.end === center.start) blocks.unshift(before);
      if (after?.start === center.end) blocks.push(after);
      render(view, this.blocks, blocks);
      this.blocks = blocks;
      const end = this.blocks[this.blocks.length - 1].end;
      view.style.setProperty("--before", (this.blocks[0].start - first) * this.height + "px");
      view.style.setProperty("--after", Math.max(0, total - end) * this.height + "px");
      const line = center.rows[row - center.start];
      view.scrollTop = (row === first ? 0 : line.offsetTop) + delta + moved;
      this.anchor = { line, delta, width: view.clientWidth };
      if (moved) {
        this.loading = false;
        this.update();
      }
    } catch (error) {
      if (!stale()) this.host.error(error);
    } finally {
      if (generation === this.generation) this.loading = false;
    }
  }

  // 자동 줄바꿈이 있는 구간은 실제 행 위치를 쓴다. 스크롤바로 건너뛴 빈 구간에서만 높이로 추정한다.
  private position(): { row: number; delta: number } {
    const y = this.viewport!.scrollTop;
    const first = this.blocks[0];
    const last = this.blocks[this.blocks.length - 1];
    const end = last.rows[last.rows.length - 1];
    if (y + this.height / 2 < first.rows[0].offsetTop)
      return { row: this.first + Math.floor(y / this.height), delta: 0 };
    const bottom = end.offsetTop + end.offsetHeight;
    if (y >= bottom) return { row: last.end + Math.floor((y - bottom) / this.height), delta: 0 };
    const top = (row: number) => {
      const b = this.find(row)!;
      return b.rows[row - b.start].offsetTop;
    };
    const row = visibleRow(first.start, last.end, y + this.height / 2, top);
    return { row, delta: y - top(row) };
  }

  private update(): void {
    if (this.loading || !this.viewport || !this.center) return;
    this.restoreWidth();
    const { scrollTop, scrollHeight, clientHeight, clientWidth } = this.viewport;
    if (scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1) return this.live();
    const { row, delta } = this.position();
    const page = this.find(row);
    if (page) this.anchor = { line: page.rows[row - page.start], delta, width: clientWidth };
    const behind = this.total - row;
    if (behind <= this.host.liveRows() && !this.changed) this.live(Math.max(0, behind), delta);
    else if (behind <= this.host.liveRows() || row < this.center.start || row >= this.center.end)
      void this.go(row, { delta, scrollTop });
  }
}
