/** 채널은 청크 시작 바이트와 파싱 후의 파일 행 수를 보낸다. */
export interface Frame {
  offset: number;
  historyEnd: number;
  bytes: Uint8Array;
}

export const FRAME_HEADER_BYTES = 16;
export const ATTACH_HEADER_BYTES = FRAME_HEADER_BYTES + 1;

function parseHeader(data: ArrayBuffer | Uint8Array, size: number) {
  const view = data instanceof Uint8Array ? data : new Uint8Array(data);
  if (view.byteLength < size) throw new Error("terminal frame too short");
  const dv = new DataView(view.buffer, view.byteOffset, size);
  const count = (i: number) => dv.getUint32(i, true) + dv.getUint32(i + 4, true) * 2 ** 32;
  const offset = count(0);
  const historyEnd = count(8);
  if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(historyEnd))
    throw new Error("frame offset exceeds Number.MAX_SAFE_INTEGER");
  return { view, offset, historyEnd };
}

export function parseFrame(data: ArrayBuffer | Uint8Array): Frame {
  const { view, offset, historyEnd } = parseHeader(data, FRAME_HEADER_BYTES);
  return { offset, historyEnd, bytes: view.subarray(FRAME_HEADER_BYTES) };
}

/** 최초 접속의 단말 질의만 아직 응답하지 않은 라이브 질의다. */
export interface AttachBody {
  endOffset: number;
  historyEnd: number;
  firstAttach: boolean;
  replay: Uint8Array;
}

export function parseAttachBody(data: ArrayBuffer | Uint8Array): AttachBody {
  const { view, offset, historyEnd } = parseHeader(data, ATTACH_HEADER_BYTES);
  return { endOffset: offset, historyEnd, firstAttach: view[FRAME_HEADER_BYTES] !== 0, replay: view.subarray(ATTACH_HEADER_BYTES) };
}
