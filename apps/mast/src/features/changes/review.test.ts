// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { copyText } from "../wsl/clipboard";
import { presentDiff } from "./diff-presentation";
import { renderDiff } from "./diff-presentation-view";
import { Review, reviewMarkdown, type ReviewFile, type ReviewNote } from "./review";
import { reviewRows, splitRuns } from "./review-lines";
import { ChangesSessions } from "./sessions";

vi.mock("../wsl/clipboard", () => ({ copyText: vi.fn(async () => true) }));

const file: ReviewFile = {
  root: "/repo", scope: "feature · all", path: "new.ts", originalPath: "old.ts", untracked: false,
};
const patch = [
  "diff --git a/old.ts b/new.ts", "--- a/old.ts", "+++ b/new.ts",
  "@@ -11,3 +18,4 @@", " keep", "-old", "+new", "+second", " end",
  "@@ -31 +46 @@", "-before", "\\ No newline at end of file", "+after", "",
].join("\n");

function render(notes: ReviewNote[] = [], text = patch) {
  const root = document.createElement("div");
  const diff = document.createElement("div");
  const review = new Review(root, notes);
  root.append(review.button, diff);
  document.body.replaceChildren(root);
  renderDiff(diff, text, { scope: "all", comments: { review, file }, untracked: false, unborn: false, truncated: false });
  const side = (name: "before" | "after") => diff.querySelectorAll<HTMLElement>(".diff-side")[name === "before" ? 0 : 1];
  return { review, notes, root, diff, side };
}

function key(el: HTMLElement, key: string, options: KeyboardEventInit = {}): void {
  el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options }));
}

function type(text: string): HTMLTextAreaElement {
  const field = document.activeElement as HTMLTextAreaElement;
  expect(field.tagName).toBe("TEXTAREA");
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  return field;
}

afterEach(() => {
  vi.clearAllMocks();
  document.body.replaceChildren();
  sessionStorage.clear();
});

describe("줄별 리뷰", () => {
  it("변경 전과 후의 실제 줄 번호를 보존하고 빈칸과 메타데이터는 건너뛴다", () => {
    const { diff, side, notes } = render();
    const before = side("before").querySelector<HTMLButtonElement>(".review-add")!;
    const after = side("after").querySelector<HTMLButtonElement>(".review-add")!;
    expect(before.title).toContain("before line 11");
    expect(after.title).toContain("after line 18");
    for (const number of [12, 13, 31]) {
      key(before, "ArrowDown");
      expect(before.title).toContain("line " + number);
    }
    expect(diff.querySelectorAll(".diff-meta[data-line],.diff-gap[data-line]")).toHaveLength(0);
    before.click();
    const field = type("삭제 이유가 궁금합니다.");
    key(field, "Enter", { ctrlKey: true, isComposing: true });
    expect(notes[0].text).toBe("");
    key(field, "Enter", { ctrlKey: true });
    expect(notes[0]).toMatchObject({ line: 31, side: "before", code: "-before" });
    expect(reviewMarkdown(notes)).toContain("old.ts:31");
    expect(diff.querySelector(".review-card p")?.textContent).toBe("삭제 이유가 궁금합니다.");
  });

  it("같은 화면 행의 양쪽 코멘트와 연속 추가 줄을 정렬하고 저장된 것만 복사한다", async () => {
    const { root, diff, review, notes } = render();
    review.start(file, "before", 12, "-old");
    key(type("before"), "Enter", { ctrlKey: true });
    review.start(file, "after", 19, "+new");
    key(type("<img src=x>"), "Enter", { metaKey: true });
    review.start(file, "after", 20, "+second");
    type("not yet");
    expect(diff.querySelectorAll(".review-card")).toHaveLength(3);
    expect(diff.querySelector("img")).toBeNull();
    const presentation = presentDiff(patch);
    const slots = reviewRows(notes, presentation.before, presentation.after);
    expect([...slots.values()].map((rows) => rows.length)).toEqual([2, 1]);
    for (const runs of [presentation.before, presentation.after]) {
      const blocks = splitRuns(runs, [...slots.keys()]);
      expect(blocks.flat().map((r) => r.text).join("")).toBe(runs.map((r) => r.text).join(""));
    }
    review.button.click();
    root.querySelector<HTMLButtonElement>(".review-copy")!.click();
    expect(copyText).toHaveBeenCalledWith(reviewMarkdown(notes));
    expect(reviewMarkdown(notes)).toContain("new.ts:19");
    expect(reviewMarkdown(notes)).not.toContain("not yet");
  });

  it("수정과 취소, 삭제가 가능하고 내용이 달라진 같은 번호 줄로 코멘트를 옮기지 않는다", () => {
    const { review, diff, notes } = render();
    review.start(file, "after", 19, "+new");
    key(type("original"), "Enter", { ctrlKey: true });
    diff.querySelector<HTMLButtonElement>(".review-card header button")!.click();
    key(type("cancel"), "Escape");
    expect(notes[0].text).toBe("original");
    diff.querySelector<HTMLButtonElement>(".review-card header button")!.click();
    key(type("edited"), "Enter", { ctrlKey: true });
    const changed = render(notes, patch.replace("+new\n", "+different\n"));
    expect(changed.diff.querySelector(".review-card")).toBeNull();
    changed.review.button.click();
    expect(changed.root.querySelector(".review-card p")?.textContent).toBe("edited");
    changed.root.querySelector<HTMLButtonElement>(".review-card header button:last-child")!.click();
    expect(notes).toHaveLength(0);
  });

  it("연속 4,000줄은 버튼 한 개와 코드 span 하나로 유지하고 잘린 패치는 코멘트를 막는다", () => {
    const text = "@@ -0,0 +1,4000 @@\n" + "+ok\n".repeat(4000);
    const { diff } = render([], text);
    expect(diff.querySelectorAll(".review-add")).toHaveLength(1);
    expect(diff.querySelectorAll(".diff-added")).toHaveLength(1);
    expect(render([], text.slice(0, -10)).diff.querySelector(".review-add")).toBeNull();
  });

  it("공통 파일 헤더만 접어 한 번 표시하고 두 쪽의 hunk와 줄 번호는 남긴다", () => {
    const { diff, side } = render();
    expect(diff.querySelector("summary")?.textContent).toBe(file.path);
    expect(diff.querySelector("details pre")?.textContent).toContain("--- a/old.ts");
    for (const name of ["before", "after"] as const) {
      expect(side(name).textContent).not.toContain("diff --git");
      expect(side(name).textContent).toContain("@@ -11,3 +18,4 @@");
    }
  });

  it("리뷰 목록을 읽기만 하면 기존 diff와 스크롤을 유지하고 수정한 초안만 반영한다", async () => {
    const { root, diff, review } = render();
    review.start(file, "after", 19, "+new");
    type("초안");
    const before = diff.querySelector(".diff-run");
    review.button.click();
    const first = root.querySelector("dialog")!;
    first.close();
    await vi.waitFor(() => expect(first.isConnected).toBe(false));
    expect(diff.querySelector(".diff-run")).toBe(before);
    review.button.click();
    const second = root.querySelector("dialog")!;
    second.querySelector("textarea")!.focus();
    type("바뀐 초안");
    second.close();
    await vi.waitFor(() => expect(diff.querySelector("textarea")?.value).toBe("바뀐 초안"));
  });

  it("탭을 떠나거나 웹뷰가 자동 리로드돼도 초안을 유지하고 탭을 닫으면 제거한다", () => {
    const sessions = new ChangesSessions();
    const notes = sessions.forTab(12).notes = [] as ReviewNote[];
    const { review } = render(notes);
    review.start(file, "after", 20, "+second");
    type("확인 중");
    expect(sessions.closingReview({ type: "closeTab", tab: 12 }, null)).toBe(true);
    expect(sessionStorage.length).toBe(0);
    sessions.backup();
    const restored = new ChangesSessions();
    render(restored.forTab(12).notes);
    expect(document.querySelector("textarea")?.value).toBe("확인 중");
    expect(sessionStorage.length).toBe(0);
    restored.prune(new Set([13]));
    expect(restored.forTab(12).notes).toBeUndefined();
    expect(restored.closingReview({ type: "closeTab", tab: 12 }, null)).toBe(false);
  });
});
