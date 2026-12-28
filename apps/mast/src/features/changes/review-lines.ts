import type { DiffRun } from "./diff-presentation";
import type { DiffSide, Review, ReviewFile, ReviewNote } from "./review";

export interface LineReview {
  review: Review;
  file: ReviewFile;
}

function excerpt(text: string, index: number): string {
  let start = 0;
  for (let i = 0; i < index; i++) start = text.indexOf("\n", start) + 1;
  const newline = text.indexOf("\n", start);
  const line = text.slice(start, newline < 0 ? text.length : newline).replace(/\r$/, "");
  return line.length > 300 ? line.slice(0, 220) + "…" + line.slice(-79) : line;
}

// 실제 줄 번호가 없는 헤더, 빈 패딩, 개행 없음 표식도 화면에서는 한 줄을 차지한다.
export function reviewRows(
  notes: ReviewNote[],
  before: DiffRun[],
  after: DiffRun[],
): Map<number, ReviewNote[]> {
  const result = new Map<number, ReviewNote[]>();
  for (const note of notes) {
    let row = 0;
    for (const run of note.side === "before" ? before : after) {
      if (run.firstLine !== undefined) {
        const offset = note.line - run.firstLine;
        if (offset >= 0 && offset < run.rows && excerpt(run.text, offset) === note.code) {
          const index = row + offset;
          const group = result.get(index) ?? [];
          group.push(note);
          result.set(index, group);
          break;
        }
      }
      row += run.rows;
    }
  }
  return result;
}

// 코멘트가 있는 줄에서만 양쪽 블록을 끊는다. 긴 연속 추가도 평소에는 span 하나다.
export function splitRuns(runs: readonly DiffRun[], cuts: number[]): DiffRun[][] {
  if (!cuts.length) return [runs.slice()];
  const blocks: DiffRun[][] = [[]];
  let row = 0;
  for (const run of runs) {
    let offset = 0;
    let start = 0;
    while (offset < run.rows) {
      const cut = cuts[blocks.length - 1];
      const count = cut === undefined ? run.rows - offset : Math.min(run.rows - offset, cut - row + 1);
      let end = run.text.length;
      if (offset + count < run.rows) {
        end = start;
        for (let i = 0; i < count; i++) end = run.text.indexOf("\n", end) + 1;
      }
      blocks[blocks.length - 1].push({
        tone: run.tone, text: run.text.slice(start, end), rows: count,
        firstLine: run.firstLine === undefined ? undefined : run.firstLine + offset,
      });
      start = end;
      offset += count;
      row += count;
      if (cut === row - 1) blocks.push([]);
    }
  }
  return blocks;
}

export function installGutter(section: HTMLElement, side: DiffSide, { review, file }: LineReview): void {
  const selector = ".diff-run[data-line]";
  const first = section.querySelector<HTMLElement>(selector);
  if (!first) return;
  const add = document.createElement("button");
  add.className = "review-add";
  add.type = "button";
  let current = first;
  let index = 0;

  function move(run: HTMLElement, offset: number): void {
    current = run;
    index = offset;
    if (add.parentElement !== run) run.append(add);
    add.style.top = `${offset}lh`;
    add.title = `Comment on ${side} line ${Number(run.dataset.line) + index} (↑ ↓)`;
    add.setAttribute("aria-label", add.title);
  }
  move(first, 0);
  section.addEventListener("pointermove", (event) => {
    if (!(event.target instanceof HTMLElement) || !event.target.matches(selector)) return;
    const run = event.target;
    const box = run.getBoundingClientRect();
    const count = Number(run.dataset.rows);
    const offset = Math.max(0, Math.min(count - 1, Math.floor((event.clientY - box.top) * count / box.height)));
    if (run !== current || index !== offset) move(run, offset);
  });
  add.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const delta = event.key === "ArrowDown" ? 1 : -1;
    const next = index + delta;
    if (next >= 0 && next < Number(current.dataset.rows)) {
      move(current, next);
    } else {
      const runs = Array.from(section.querySelectorAll<HTMLElement>(selector));
      const neighbor = runs[runs.indexOf(current) + delta];
      if (!neighbor) return;
      move(neighbor, delta === 1 ? 0 : Number(neighbor.dataset.rows) - 1);
    }
    add.focus();
    add.scrollIntoView({ block: "nearest" });
  });
  add.addEventListener("click", () => {
    const code = excerpt(current.firstChild!.textContent!, index);
    review.start(file, side, Number(current.dataset.line) + index, code);
  });
}
