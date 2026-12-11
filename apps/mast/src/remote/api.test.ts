// @vitest-environment happy-dom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  clearToken,
  fetchScreen,
  fetchState,
  loadToken,
  postInput,
  REQUEST_TIMEOUT_MS,
  RequestTimeoutError,
  saveToken,
} from "./api";
import { PollSchedule } from "./poller";
import type { TabId } from "../shared/types";

const TOKEN = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";
const TAB = 7 as unknown as TabId;

/** signal 이 abort 되면 즉시 거절되는 매달린 fetch 를 흉내 낸다. */
function hungFetch(): {
  mock: ReturnType<typeof vi.fn>;
  signals: AbortSignal[];
} {
  const signals: AbortSignal[] = [];
  const mock = vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
    const signal = init?.signal;
    if (signal !== undefined && signal !== null) signals.push(signal);
    return new Promise<Response>((_resolve, reject) => {
      signal?.addEventListener("abort", () => {
        reject(new DOMException("The operation was aborted.", "AbortError"));
      });
    });
  });
  return { mock, signals };
}

beforeEach(() => {
  vi.useFakeTimers();
  saveToken(TOKEN);
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  clearToken();
});

describe("Local HTTP api request timeout", () => {
  it("aborts a hung fetch after REQUEST_TIMEOUT_MS and rejects with RequestTimeoutError", async () => {
    const { mock, signals } = hungFetch();
    vi.stubGlobal("fetch", mock);

    const pending = fetchState();
    const caught = pending.catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS - 1);
    expect(signals).toHaveLength(1);
    expect(signals[0].aborted).toBe(false);

    await vi.advanceTimersByTimeAsync(1);
    const error = await caught;
    expect(signals[0].aborted).toBe(true);
    expect(error).toBeInstanceOf(RequestTimeoutError);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("aborts a stalled response body read within the same deadline", async () => {
    const half = Math.floor(REQUEST_TIMEOUT_MS / 2);
    let signal: AbortSignal | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
        signal = init?.signal ?? null;
        return new Promise<Response>((resolve) => {
          setTimeout(() => {
            const headers = new Headers({
              "X-Mast-End-Offset": "10",
              "X-Mast-Reset": "1",
              "X-Mast-Cols": "80",
              "X-Mast-Rows": "24",
              "X-Mast-Size-Owner": "desktop",
              "X-Mast-Session": "1:7",
            });
            const stalledResponse = {
              ok: true,
              status: 200,
              headers,
              arrayBuffer: () => new Promise<ArrayBuffer>(() => undefined),
            } as unknown as Response;
            resolve(stalledResponse);
          }, half);
        });
      }),
    );

    const pending = fetchScreen(TAB, null);
    const caught = pending.catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(half);
    expect(signal!.aborted).toBe(false);

    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS - half);
    const error = await caught;
    expect(signal!.aborted).toBe(true);
    expect(error).toBeInstanceOf(RequestTimeoutError);
  });

  it("clears the timeout timer when a request completes normally", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("", { status: 200 })),
    );

    await postInput(TAB, "1:7", "ls\r");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("ignores a late 401 reply that arrives after the request timed out", async () => {
    let resolveFetch: ((response: Response) => void) | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        () =>
          new Promise<Response>((resolve) => {
            resolveFetch = resolve;
          }),
      ),
    );

    const pending = fetchState();
    const caught = pending.catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS);
    expect(await caught).toBeInstanceOf(RequestTimeoutError);

    resolveFetch!(new Response('{"error":"unauthorized"}', { status: 401 }));
    await vi.advanceTimersByTimeAsync(0);
    expect(loadToken()).toBe(TOKEN);
  });

  it("lets PollSchedule recover on the next interval after a hung fetch times out", async () => {
    const snapshots = { revision: 1, state: { workspaces: [], activeWorkspace: null, nextId: 1, revision: 1 } };
    let attempt = 0;
    const settled: number[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
        attempt += 1;
        if (attempt === 1) {
          return new Promise<Response>((_resolve, reject) => {
            init?.signal?.addEventListener("abort", () => {
              reject(new DOMException("aborted", "AbortError"));
            });
          });
        }
        return Promise.resolve(
          new Response(JSON.stringify(snapshots), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          }),
        );
      }),
    );

    const schedule = new PollSchedule({
      intervalMs: 2000,
      poll: async () => {
        const snapshot = await fetchState();
        settled.push(snapshot.revision);
      },
    });
    schedule.start();
    expect(attempt).toBe(1);

    // 첫 요청은 반열림 연결에 걸려 REQUEST_TIMEOUT_MS 뒤에 중단된다.
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS);
    expect(attempt).toBe(1);
    expect(settled).toEqual([]);

    // 중단 뒤 다음 폴 간격에 새 요청이 나가 정상 복구된다.
    await vi.advanceTimersByTimeAsync(2000);
    expect(attempt).toBe(2);
    expect(settled).toEqual([1]);
    schedule.stop();
  });
});
