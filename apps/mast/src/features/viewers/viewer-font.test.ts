// @vitest-environment happy-dom
import { loadAppStyles } from "../../../tests/app-styles";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
  DEFAULT_VIEWER_FONT_SIZE,
  adjustViewerFontSize,
  applyViewerFontSettings,
  registerViewerFontTarget,
  resetViewerFontSize,
  unregisterViewerFontTarget,
  viewerFontSize,
} from "./viewer-font";
import type { ViewerFontTarget } from "./viewer-font";
import type { UiSettings } from "../../infrastructure/backend";

loadAppStyles();

function settings(fontFamily: string | null, fontSize: number | null): UiSettings {
  return { fontFamily, fontSize, highlightLanguages: null, log: null, remote: null, showTabIds: null, macOptionIsMeta: null };
}

describe("뷰어 글꼴", () => {
  afterEach(() => {
    document.body.replaceChildren();
    applyViewerFontSettings(settings(null, null));
  });

  it("글꼴은 코드에만 적용하고 설정을 지우면 기본값으로 돌아간다", () => {
    const lines = document.createElement("div");
    lines.className = "text-lines";
    const code = document.createElement("div");
    code.className = "text-line";
    lines.append(code);
    const prose = document.createElement("div");
    prose.className = "markdown-body";
    document.body.append(lines, prose);
    const original = getComputedStyle(prose).fontFamily;
    applyViewerFontSettings(settings("Consolas", 15));
    expect(getComputedStyle(code).fontFamily).toBe("Consolas");
    expect(getComputedStyle(code).fontSize).toBe("15px");
    expect(getComputedStyle(prose).fontFamily).toBe(original);
    adjustViewerFontSize(1);
    expect(getComputedStyle(code).fontSize).toBe("16px");
    applyViewerFontSettings(settings(null, null));
    expect(getComputedStyle(code).fontFamily).toBe("monospace");
    expect(getComputedStyle(code).fontSize).toBe(DEFAULT_VIEWER_FONT_SIZE + "px");
  });
});

// 뷰어 줌 (v0.3.8) — 종전의 "부팅 뒤에 다시 부르지 말 것" 지뢰를 해체한 경로다.
// 여기서 잠그는 것은 모듈 상태의 규칙(클램프·기준값·라이브 밀어내기)이고, 그
// 결과로 행 격자가 실제로 다시 앉는지는 뷰가 필요하므로 features/viewers/text/view.test.ts 몫이다.
describe("뷰어 줌", () => {
  /** 레지스트리 계약만 보면 되므로 DOM 이 필요 없다 (실제 격자 재계산은
   *  features/viewers/text/view.test.ts 가 본다). */
  function target(): ViewerFontTarget & { sizes: number[] } {
    const sizes: number[] = [];
    return { sizes, setViewerFontSize: (size) => sizes.push(size) };
  }

  beforeEach(() => {
    applyViewerFontSettings(settings(null, null));
  });

  // 모듈 상태는 이 describe 를 벗어나서도 남는다 — 나갈 때 되돌려 파일 안 실행
  // 순서에 무관하게 만든다 (features/viewers/text/view.test.ts 의 같은 관례).
  afterEach(() => {
    applyViewerFontSettings(settings(null, null));
  });

  it("줌은 기본 크기에서 ±1px 씩 움직인다", () => {
    adjustViewerFontSize(1);
    expect(viewerFontSize()).toBe(DEFAULT_VIEWER_FONT_SIZE + 1);
    adjustViewerFontSize(-1);
    expect(viewerFontSize()).toBe(DEFAULT_VIEWER_FONT_SIZE);
  });

  it("줌은 settings 값에서 출발한다", () => {
    applyViewerFontSettings(settings(null, 20));
    adjustViewerFontSize(1);
    expect(viewerFontSize()).toBe(21);
  });

  it("클램프는 터미널과 같은 6~72 다", () => {
    applyViewerFontSettings(settings(null, 72));
    adjustViewerFontSize(1);
    expect(viewerFontSize()).toBe(72);

    applyViewerFontSettings(settings(null, 6));
    adjustViewerFontSize(-1);
    expect(viewerFontSize()).toBe(6);
  });

  it("리셋은 settings 기준값으로 돌아간다 (미설정이면 기본값)", () => {
    applyViewerFontSettings(settings(null, 16));
    adjustViewerFontSize(4);
    expect(viewerFontSize()).toBe(20);
    resetViewerFontSize();
    expect(viewerFontSize()).toBe(16);

    applyViewerFontSettings(settings(null, null));
    adjustViewerFontSize(4);
    resetViewerFontSize();
    expect(viewerFontSize()).toBe(DEFAULT_VIEWER_FONT_SIZE);
  });

  it("등록된 뷰에 새 크기가 밀린다 — 무변경 호출은 밀지 않는다", () => {
    const view = target();
    registerViewerFontTarget(view);
    adjustViewerFontSize(1);
    adjustViewerFontSize(1);
    expect(view.sizes).toEqual([13, 14]);

    // 경계에 걸려 값이 그대로면 재적용도 없다 (무변경 재렌더 낭비 금지).
    applyViewerFontSettings(settings(null, 72));
    view.sizes.length = 0;
    adjustViewerFontSize(1);
    expect(view.sizes).toEqual([]);

    unregisterViewerFontTarget(view);
  });

  it("해제한 뷰에는 더 이상 밀지 않는다 (dispose 짝)", () => {
    const view = target();
    registerViewerFontTarget(view);
    adjustViewerFontSize(1);
    unregisterViewerFontTarget(view);
    adjustViewerFontSize(1);
    resetViewerFontSize();
    expect(view.sizes).toEqual([13]);
  });

  it("설정 재적용은 줌을 기준값으로 되감고 살아있는 뷰에 밀어 준다", () => {
    const view = target();
    registerViewerFontTarget(view);
    adjustViewerFontSize(5);
    view.sizes.length = 0;

    applyViewerFontSettings(settings(null, 14));
    expect(viewerFontSize()).toBe(14);
    expect(view.sizes).toEqual([14]);

    unregisterViewerFontTarget(view);
  });
});
