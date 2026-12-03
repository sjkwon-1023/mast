// @vitest-environment node
import { describe, expect, it } from "vitest";

import { applyThemeMarker, isLightTheme } from "./theme";

// 표식만 읽고 쓰므로 DOM 대신 dataset 을 가진 객체를 루트로 넘긴다.
function fakeRoot(): HTMLElement {
  return { dataset: {} } as unknown as HTMLElement;
}

describe("applyThemeMarker", () => {
  it("marks the root only for the light boot theme", () => {
    const root = fakeRoot();
    applyThemeMarker({ theme: "light" }, root);
    expect(root.dataset.theme).toBe("light");
    expect(isLightTheme(root)).toBe(true);
  });

  it("leaves the root unmarked when the theme is absent or null", () => {
    for (const settings of [{}, { theme: null }]) {
      const root = fakeRoot();
      applyThemeMarker(settings, root);
      expect(root.dataset.theme).toBeUndefined();
      expect(isLightTheme(root)).toBe(false);
    }
  });
});
