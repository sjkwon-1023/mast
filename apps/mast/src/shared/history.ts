import type { IParser } from "@xterm/headless";

/** at이 음수면 화면 바로 위부터 거꾸로 세고 0이면 남아 있는 첫 행이다. */
export interface HistoryPage {
  first: number;
  start: number;
  total: number;
  data: string;
}

export type ReadPage = (at: number) => Promise<HistoryPage | null>;

export const LIVE_ROWS = 512;

// ED 3와 DECSED 3을 모두 관찰하고 xterm의 기본 처리를 계속한다.
export function onEraseScrollback(parser: IParser, clear: () => void): void {
  const erase = (params: (number | number[])[]) => {
    if (params[0] === 3) clear();
    return false;
  };
  parser.registerCsiHandler({ final: "J" }, erase);
  parser.registerCsiHandler({ prefix: "?", final: "J" }, erase);
}
