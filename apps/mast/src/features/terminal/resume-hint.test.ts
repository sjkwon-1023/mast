// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { showResumeHint } from "./resume-hint";
import { copyText } from "../wsl/clipboard";

vi.mock("../wsl/clipboard", () => ({ copyText: vi.fn() }));

afterEach(() => {
  document.body.replaceChildren();
  vi.resetAllMocks();
});

function open() {
  const view = { root: document.createElement("div"), focus: vi.fn() };
  document.body.append(view.root);
  showResumeHint(view, "codex resume xyz");
  return { view, button: view.root.querySelector("button")! };
}

describe("재개 안내", () => {
  it("사용자가 선택하기 전에는 복사하거나 포커스를 옮기지 않는다", () => {
    const { view, button } = open();
    expect(view.root.querySelector("code")?.textContent).toBe("codex resume xyz");
    expect(copyText).not.toHaveBeenCalled();
    expect(view.focus).not.toHaveBeenCalled();
    button.focus();
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(view.root.childElementCount).toBe(0);
    expect(view.focus).toHaveBeenCalledOnce();
    expect(copyText).not.toHaveBeenCalled();
  });

  it("복사에 실패하면 사용자가 명령을 선택할 수 있고 성공하면 닫힌다", async () => {
    vi.mocked(copyText).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const { view, button } = open();
    button.click();
    await vi.waitFor(() => expect(view.root.textContent).toContain("Copy failed"));
    expect(view.root.textContent).toContain("codex resume xyz");
    button.click();
    await vi.waitFor(() => expect(view.root.childElementCount).toBe(0));
    expect(copyText).toHaveBeenLastCalledWith("codex resume xyz");
  });
});
