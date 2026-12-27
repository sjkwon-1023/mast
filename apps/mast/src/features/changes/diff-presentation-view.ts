import { presentDiff } from "./diff-presentation";
import type { DiffRun, DiffPresentation } from "./diff-presentation";
import type { GitDiffScope, GitStatus } from "../../infrastructure/backend";
import { installGutter, reviewRows, splitRuns, type LineReview } from "./review-lines";
import type { DiffSide, ReviewNote } from "./review";

interface DiffViewOptions {
  scope: GitDiffScope;
  comparison?: GitStatus["comparison"];
  comments?: LineReview;
  untracked: boolean;
  unborn: boolean;
  truncated: boolean;
}

function codeBlock(runs: readonly DiffRun[], numbered = false): HTMLPreElement {
  const pre = document.createElement("pre");
  pre.className = "diff-code";
  for (const run of runs) {
    const span = document.createElement("span");
    span.className = `diff-run diff-${run.tone}`;
    span.textContent = run.text;
    if (numbered && run.firstLine !== undefined) {
      const first = run.firstLine;
      span.dataset.line = String(first);
      span.dataset.rows = String(run.rows);
      span.dataset.numbers = Array.from({ length: run.rows }, (_, i) => first + i).join("\n");
    }
    if (run.tone === "gap") span.setAttribute("aria-hidden", "true");
    pre.append(span);
  }
  return pre;
}

function side(
  label: string, runs: DiffRun[], position: DiffSide,
  rows: Map<number, ReviewNote[]>, comments?: LineReview, focus?: ReviewNote,
): HTMLElement {
  const section = document.createElement("section");
  section.className = "diff-side";
  section.setAttribute("aria-label", label);
  const heading = document.createElement("div");
  heading.className = "diff-side-heading";
  heading.textContent = label;
  section.append(heading);
  if (!comments) {
    section.append(codeBlock(runs));
    return section;
  }
  const cuts = [...rows.keys()].sort((a, b) => a - b);
  for (const [index, block] of splitRuns(runs, cuts).entries()) {
    const gridRow = index * 3 + 2;
    if (block.length) {
      const pre = codeBlock(block, true);
      pre.style.gridRow = String(gridRow);
      section.append(pre);
    }
    for (const note of rows.get(cuts[index]) ?? []) {
      if (note.side !== position) continue;
      const card = comments.review.card(note);
      if (note === focus) card.dataset.focus = "";
      card.style.gridRow = String(gridRow + (position === "before" ? 1 : 2));
      section.append(card);
    }
  }
  installGutter(section, position, comments);
  return section;
}

export function renderDiff(
  parent: HTMLElement,
  text: string,
  options: DiffViewOptions,
): Pick<DiffPresentation, "mode" | "notice"> {
  const presentation = presentDiff(text, options.truncated);
  parent.dataset.presentation = presentation.mode;
  if (presentation.mode === "comparison") {
    const before = options.comparison ? `Merge base ${options.comparison.base.slice(0, 8)}`
      : options.untracked || (options.unborn && options.scope !== "working")
      ? "Empty"
      : options.scope === "working" ? "Index" : "HEAD";
    const after = options.comparison ? `HEAD ${options.comparison.head.slice(0, 8)}`
      : options.scope === "staged"
      ? "Index"
      : options.untracked ? "Untracked file" : "Working tree";
    const comparison = document.createElement("div");
    comparison.className = "diff-comparison";
    parent.replaceChildren(comparison);
    const comments = options.comments;
    const header = presentation.before[0];
    if (comments && header?.tone === "meta" && presentation.before[1]?.text.startsWith("@@ ")) {
      const details = document.createElement("details");
      details.className = "diff-file-header";
      const label = document.createElement("summary");
      label.textContent = comments.file.path;
      label.title = "Show Git patch header";
      details.append(label, codeBlock([header]));
      parent.prepend(details);
      presentation.before.shift();
      presentation.after.shift();
    }
    function draw(focus?: ReviewNote): void {
      const notes = comments?.review.forFile(comments.file) ?? [];
      const rows = reviewRows(notes, presentation.before, presentation.after);
      comparison.replaceChildren(
        side(`Before · ${before}`, presentation.before, "before", rows, comments, focus),
        side(`After · ${after}`, presentation.after, "after", rows, comments, focus),
      );
      if (focus) {
        const field = comparison.querySelector<HTMLTextAreaElement>(".review-card[data-focus] textarea");
        field?.focus();
        field?.closest("article")?.scrollIntoView({ block: "nearest" });
      }
    }
    if (comments) {
      comparison.classList.add("reviewable");
      comments.review.redraw = draw;
    }
    draw();
  } else {
    parent.replaceChildren(codeBlock(presentation.unified));
  }
  return { mode: presentation.mode, notice: presentation.notice };
}
