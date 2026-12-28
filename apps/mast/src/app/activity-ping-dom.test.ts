// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { installActivityPing } from "./activity-ping";

afterEach(() => vi.useRealTimers());

describe("활동 보고", () => {
  it("자동 리셋이 꺼지면 입력과 화면 상태 변화를 보고하지 않는다", () => {
    const send = vi.fn();
    installActivityPing(false, send);
    document.body.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true }));
    document.dispatchEvent(new Event("visibilitychange"));
    expect(send).not.toHaveBeenCalled();
  });

  it("각 입력을 보고하고 연속 입력 중에도 화면 상태 변화는 즉시 알린다", () => {
    vi.useFakeTimers();
    const send = vi.fn();
    installActivityPing(true, send);
    for (const event of [new WheelEvent("wheel"), new MouseEvent("mousedown"), new KeyboardEvent("keydown")]) {
      document.body.dispatchEvent(event);
      document.body.dispatchEvent(event);
      expect(send.mock.calls).toEqual([[null]]);
      send.mockClear();
      vi.advanceTimersByTime(10_000);
    }
    document.body.dispatchEvent(new KeyboardEvent("keydown"));
    document.dispatchEvent(new Event("visibilitychange"));
    expect(send.mock.calls).toEqual([[null], [document.visibilityState === "visible"]]);
  });
});
