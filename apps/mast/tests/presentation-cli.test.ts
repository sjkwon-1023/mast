// @vitest-environment node
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { installCli } from "./setup-script";

const WSL_SCRIPTS = fileURLToPath(new URL("../../../scripts/wsl", import.meta.url));
const HELPER = join(WSL_SCRIPTS, "mast-presentation.py");
const ROOT = mkdtempSync(join(tmpdir(), "mast-presentation-cli-"));
const linuxSuite = process.platform === "linux" ? describe : describe.skip;

afterAll(() => {
  rmSync(ROOT, { recursive: true, force: true });
});

// 가짜 Mast 는 전송 함수 자리(_write_terminal)에서 응답 파일을 쓴다. REPLY 가 None 이면 응답하지 않는다.
const PRELUDE = String.raw`
import base64, contextlib, importlib.util, io, json, os, pathlib, sys
spec = importlib.util.spec_from_file_location("mast_presentation", sys.argv[1])
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)
b = p.browser
REPLY = None
sent = []
paths = []
def answer(sequence):
    sent.append(sequence)
    body = sequence.rstrip(b"\x07").split(b";")
    reply_path = pathlib.Path(base64.b64decode(body[3]).decode())
    paths.append(str(reply_path))
    if REPLY is None:
        return
    partial = reply_path.with_name(reply_path.name + ".partial")
    partial.write_bytes(REPLY.encode())
    os.replace(partial, reply_path)
b._write_terminal = answer
def run_main(argv):
    # read 는 표준 출력의 바이트 버퍼에 쓰므로 .buffer 가 있는 텍스트 래퍼로 가로챈다.
    out, err = io.TextIOWrapper(io.BytesIO(), encoding="utf-8"), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            status = p.main(argv)
        except SystemExit as exit_:
            status = exit_.code
    out.flush()
    return {
        "status": status,
        "stdout": out.buffer.getvalue().decode("utf-8"),
        "stderr": err.getvalue(),
        "sent": len(sent),
        "replyDirRemoved": all(not pathlib.Path(path).parent.exists() for path in paths),
    }
`;

// 실제 apps/mast 가 쓰는 pty 를 열고 CLI 를 제어 터미널 없이 띄운다. 그러면 helper 의 tty 해석은 /dev/tty 가
// 실패한 뒤 fd 0/1/2 가 가리키는 /dev/pts 로 내려간다. 셸이 Mast 탭 안에 있어도 그 탭으로 질의가 새지 않는다.
const PTY_DRIVER = String.raw`
import base64, json, os, pathlib, pty, select, subprocess, sys, time
spec = json.loads(sys.argv[1])
master, slave = pty.openpty()
proc = subprocess.Popen(spec["argv"], stdin=slave, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                        env=spec["env"], cwd=spec["cwd"], start_new_session=True)
os.close(slave)
queries, sends, pending = [], [], b""
def handle(chunk):
    fields = chunk[chunk.index(b"\x1b]") + 2:].split(b";")
    if fields[:2] == [b"777", b"mast-send"]:
        sends.append([fields[2].decode(), base64.b64decode(fields[3]).decode()])
    elif fields[:2] == [b"777", b"mast-query"]:
        kind, _, payload = fields[2].partition(b":")
        queries.append({"kind": kind.decode(), "request": json.loads(base64.b64decode(payload)) if payload else None})
        reply = spec["replies"].get(kind.decode())
        if reply is None:
            return
        if kind == b"delivery" and "__REQUEST_ID__" in reply:
            reply = reply.replace("__REQUEST_ID__", queries[-1]["request"]["id"])
        path = pathlib.Path(base64.b64decode(fields[3]).decode())
        partial = path.with_name(path.name + ".partial")
        partial.write_text(reply)
        os.replace(partial, path)
deadline = time.monotonic() + 30
while time.monotonic() < deadline:
    if not select.select([master], [], [], 0.05)[0]:
        continue
    try:
        data = os.read(master, 65536)
    except OSError:
        break
    if not data:
        break
    pending += data
    while b"\x07" in pending:
        chunk, pending = pending.split(b"\x07", 1)
        if b"\x1b]" in chunk:
            handle(chunk)
else:
    proc.kill()
stdout, stderr = proc.communicate(timeout=10)
print(json.dumps({"status": proc.returncode, "stdout": stdout.decode(), "stderr": stderr.decode(), "queries": queries, "sends": sends}))
`;

const LAYOUT_RESULT = { workspace: 1, revision: 3, self: 7, focused: 7, viewerPane: null, tree: { type: "leaf", pane: 7 }, panes: [] };

type Outcome = { status: number; stdout: string; stderr: string; sent: number; replyDirRemoved: boolean };
type PtyOutcome = { status: number | null; stdout: string; stderr: string; queries: { kind: string; request: unknown }[]; sends: [string, string][] };

function python(body: string, env: Record<string, string> = {}) {
  return spawnSync("python3", ["-c", `${PRELUDE}\n${body}`, HELPER], {
    encoding: "utf8",
    timeout: 30_000,
    // MAST 를 상속하지 않는다. 개발 셸이 Mast 탭 안에 있어도 실제 앱으로 질의가 나가지 않게 한다.
    env: { PATH: process.env.PATH ?? "", ...env },
  });
}

// 본문 마지막 줄이 run_main 의 JSON 이어야 한다.
function inProcess<T = Outcome>(body: string, env: Record<string, string> = {}): T {
  const result = python(body, env);
  if (result.error) throw result.error;
  expect(result.status, result.stderr).toBe(0);
  const lines = result.stdout.trim().split("\n");
  return JSON.parse(lines[lines.length - 1]) as T;
}

function assertions(body: string, env: Record<string, string> = {}) {
  const result = python(body, env);
  if (result.error) throw result.error;
  expect(result.status, result.stderr).toBe(0);
}

function reply(text: string): string {
  return `REPLY = ${JSON.stringify(text)}\n`;
}

function installedHome(name: string): { home: string; cli: string } {
  const home = mkdtempSync(join(ROOT, `${name}-`));
  const cli = installCli(home);
  return { home, cli };
}

function viaPty(argv: string[], home: string, options: { env?: Record<string, string>; replies?: Record<string, string> } = {}): PtyOutcome {
  const spec = {
    argv,
    cwd: home,
    env: { PATH: process.env.PATH ?? "", HOME: home, ...options.env },
    replies: options.replies ?? {},
  };
  const result = spawnSync("python3", ["-c", PTY_DRIVER, JSON.stringify(spec)], { encoding: "utf8", timeout: 60_000 });
  if (result.error) throw result.error;
  expect(result.status, result.stderr).toBe(0);
  return JSON.parse(result.stdout);
}

describe("작업 전달 확인", () => {
  it("잘못된 인자나 제어 문자는 송신 전에 거부한다", () => {
    assertions(`
for argv in [
    ["send", "--receipt", "#4"], ["send", "--receipt", "#4", ""],
    ["send", "--receipt", "#4x", "task"], ["send", "--receipt", "x;y", "task"],
    ["send", "--receipt", "-l", "#4", "task"],
    ["send", "--receipt", "#4", "one\\ntwo"],
    ["send", "--receipt", "#4", "x" * 24577],
    ["receipt", "other"], ["ack"], ["ack", "123456abcdef", "가" * 342],
    ["ack", "123456abcdef", "a\\x1b[2J"],
]:
    out = run_main(argv)
    assert out["status"] == 2 and out["sent"] == 0, (argv[:2], out)
`, { MAST: "1" });
  });

  it("회신을 못 받은 경우 요청 번호를 알려주고 다시 보내지 않는다", () => {
    const outcome = inProcess(`
def missing(sequence):
    sent.append(sequence)
    paths.append(base64.b64decode(sequence[:-1].split(b";")[3]).decode())
    raise TimeoutError("no reply")
b._write_terminal = missing
print(json.dumps(run_main(["send", "--receipt", "#4", "한글"])))
`, { MAST: "1" });
    const error = JSON.parse(outcome.stderr).error;
    expect(outcome).toMatchObject({ status: 1, sent: 1, stdout: "", replyDirRemoved: true });
    expect(error.id).toMatch(/^[0-9a-f]{12}$/);
    expect(error.code).toBe("timeout");
    expect(error.message).toContain(`mast receipt ${error.id}`);
  });

  it("대상이 없거나 응답 번호가 다르면 성공으로 처리하지 않는다", () => {
    const noMatch = inProcess(reply(JSON.stringify({ error: { code: "no_match", message: "No target" } })) +
      'print(json.dumps(run_main(["send", "--receipt", "#42", "작업"])))', { MAST: "1" });
    expect(noMatch.status).toBe(1);
    expect(JSON.parse(noMatch.stderr).error.code).toBe("no_match");
    const mismatch = inProcess(reply(JSON.stringify({ result: { id: "aaaaaaaaaaaa", delivery: "written" } })) +
      'print(json.dumps(run_main(["receipt", "bbbbbbbbbbbb"])))', { MAST: "1" });
    expect(mismatch.status).toBe(1);
    expect(mismatch.sent).toBe(1);
  });
});

describe("presentation CLI parsing and request shape", () => {
  it("parses the three commands, both placements, -- and dash-prefixed names", () => {
    assertions(`
import os
def req(argv): return p.make_request(p.parse_args(argv))
assert req(["layout"]) == {"action": "layout"}
assert req(["open", "--pane", "3", "/a/b"]) == {"action": "open", "path": "/a/b", "placement": {"pane": 3}}
assert req(["open", "--split", "3", "right", "/a/b"])["placement"] == {"split": {"pane": 3, "direction": "right"}}
assert req(["open", "--split", "3", "down", "/a/b"])["placement"] == {"split": {"pane": 3, "direction": "down"}}
assert req(["open", "--", "-file.md"])["path"] == os.path.realpath("-file.md")
assert req(["open", "--pane", "9007199254740991", "/a"])["placement"] == {"pane": 9007199254740991}
assert req(["diff", "--split", "4", "down"]) == {"action": "diff", "path": os.getcwd(), "placement": {"split": {"pane": 4, "direction": "down"}}}
assert req(["diff"]) == {"action": "diff", "path": os.getcwd()}
assert req(["diff", "--", "-x"])["path"] == os.path.realpath("-x")
`);
  });

  it("rejects malformed invocations with exit 2 before anything is sent", () => {
    assertions(`
import io
cases = [
    ["open", "--pane", "3", "--split", "3", "right", "/x"],
    ["open", "--pane", "0", "/x"],
    ["open", "--pane", "-1", "/x"],
    ["open", "--pane", "x", "/x"],
    ["open", "--pane", "#3", "/x"],
    ["open", "--pane", "9007199254740992", "/x"],
    ["open", "--split", "3", "up", "/x"],
    ["diff", "--split", "0", "right"],
    ["open", "/x", "extra"],
    ["open"],
    ["layout", "extra"],
    ["open", ""],
    ["diff", ""],
]
for argv in cases:
    before = len(sent)
    with contextlib.redirect_stderr(io.StringIO()):
        try:
            p.main(argv)
        except SystemExit as exit_:
            assert exit_.code == 2, (argv, exit_.code)
        else:
            raise AssertionError(("accepted", argv))
    assert len(sent) == before, argv
`, { MAST: "1" });
  });

  it("keeps shell syntax and non-ASCII path text literal, normalizes .. against the caller cwd, and sends that path", () => {
    assertions(`
import os
name = 'a b/한글 $HOME \`id\`; x'
request = p.make_request(p.parse_args(["open", name]))
assert request["path"] == os.path.realpath(name)
assert "$HOME" in request["path"] and "\`id\`" in request["path"] and "한글" in request["path"]
normalized = p.make_request(p.parse_args(["open", "../x/./y"]))["path"]
assert normalized == os.path.realpath("../x/./y") and os.path.isabs(normalized)
assert ".." not in normalized.split("/")
`);
  });

  it("puts the normalized path on the wire as the open payload", () => {
    const outcome = inProcess(`
${reply(JSON.stringify({ result: LAYOUT_RESULT }))}
import os
name = 'a b/한글 $HOME \`id\`; x'
out = run_main(["open", name])
payload = json.loads(base64.b64decode(sent[-1].rstrip(b"\\x07").split(b";")[2].split(b":", 1)[1]))
assert sent[-1].split(b";")[2].startswith(b"presentation:")
assert payload == {"action": "open", "path": os.path.realpath(name)}, payload
print(json.dumps(out))
`, { MAST: "1" });
    expect(outcome.status).toBe(0);
  });

  it("sends the diff cwd when the path is omitted", () => {
    const outcome = inProcess(`
${reply(JSON.stringify({ result: LAYOUT_RESULT }))}
import os
out = run_main(["diff", "--split", "4", "down"])
payload = json.loads(base64.b64decode(sent[-1].rstrip(b"\\x07").split(b";")[2].split(b":", 1)[1]))
assert payload == {"action": "diff", "path": os.getcwd(), "placement": {"split": {"pane": 4, "direction": "down"}}}, payload
print(json.dumps(out))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 0, sent: 1, replyDirRemoved: true });
  });
});

describe("presentation CLI results and failures", () => {
  it("prints one result line on success and deletes the reply directory", () => {
    const outcome = inProcess(`
${reply(JSON.stringify({ result: LAYOUT_RESULT }))}
print(json.dumps(run_main(["layout"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 0, stderr: "", sent: 1, replyDirRemoved: true });
    expect(JSON.parse(outcome.stdout)).toEqual(LAYOUT_RESULT);
    expect(outcome.stdout.trim().split("\n")).toHaveLength(1);
  });

  it("passes an imageViewer open result through unchanged", () => {
    const result = {
      workspace: 1,
      pane: 9,
      tab: 16,
      kind: "imageViewer",
      path: "/shots/a.png",
      active: true,
    };
    const outcome = inProcess(`
${reply(JSON.stringify({ result }))}
print(json.dumps(run_main(["open", "/shots/a.png"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 0, stderr: "", sent: 1, replyDirRemoved: true });
    expect(JSON.parse(outcome.stdout)).toEqual(result);
    expect(outcome.stdout.trim().split("\n")).toHaveLength(1);
  });

  it("passes the server error envelope through unchanged with exit 1 and no retry", () => {
    const outcome = inProcess(`
${reply(JSON.stringify({ error: { code: "not_found", message: "no such file" } }))}
print(json.dumps(run_main(["open", "/missing"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 1, stdout: "", sent: 1, replyDirRemoved: true });
    expect(outcome.stderr).toBe('{"error": {"code": "not_found", "message": "no such file"}}\n');
  });

  it("times out with exit 1, names the three causes, and sends exactly once", () => {
    const outcome = inProcess(`
ticks = iter([0.0, 0.0] + [100.0] * 5)
b.time.monotonic = lambda: next(ticks)
print(json.dumps(run_main(["layout"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 1, stdout: "", sent: 1, replyDirRemoved: true });
    const error = JSON.parse(outcome.stderr).error;
    expect(error.code).toBe("timeout");
    for (const cause of ["not inside mast", "the app is an older version", "too many requests in flight"]) {
      expect(error.message).toContain(cause);
    }
    expect(error.message).toContain("mast layout");
  });

  it("accepts a reply exactly at 1 MiB and rejects one byte more", () => {
    // 1 MiB 본문을 -c 인자로 넘기면 Linux 의 인자 길이 한도를 넘으므로 Python 쪽에서 만든다.
    const accepted = inProcess(`
REPLY = '{"result":"' + "x" * (1024 * 1024 - len('{"result":""}')) + '"}'
assert len(REPLY.encode()) == 1024 * 1024
result = run_main(["layout"])
print(json.dumps({"status": result["status"], "stderr": result["stderr"], "sent": result["sent"], "replyDirRemoved": result["replyDirRemoved"]}))
`, { MAST: "1" });
    expect(accepted).toMatchObject({ status: 0, stderr: "", sent: 1, replyDirRemoved: true });

    const rejected = inProcess(`
REPLY = '{"result":"' + "x" * (1024 * 1024 - len('{"result":""}') + 1) + '"}'
assert len(REPLY.encode()) == 1024 * 1024 + 1
print(json.dumps(run_main(["layout"])))
`, { MAST: "1" });
    expect(rejected).toMatchObject({ status: 1, stdout: "", replyDirRemoved: true });
    expect(JSON.parse(rejected.stderr).error).toEqual({ code: "too_large", message: "presentation reply exceeds 1 MiB" });
  });

  it("reports a reply without result or error, or one that is not JSON, as io_error", () => {
    const outcome = inProcess<{ statuses: number[]; errors: { code: string; message: string }[] }>(`
results = []
for reply in ['{"other": 1}', '[1]', '5', 'not json']:
    REPLY = reply
    results.append(run_main(["layout"]))
print(json.dumps({"statuses": [r["status"] for r in results], "errors": [json.loads(r["stderr"])["error"] for r in results]}))
`, { MAST: "1" });
    expect(outcome.statuses).toEqual([1, 1, 1, 1]);
    expect(outcome.errors.map((error) => error.code)).toEqual(["io_error", "io_error", "io_error", "io_error"]);
    expect(outcome.errors[0].message).toBe("Mast returned a reply without result or error");
  });

  it("fails without MAST as io_error and never reaches the terminal", () => {
    const result = spawnSync("python3", [HELPER, "layout"], { encoding: "utf8", env: { PATH: process.env.PATH ?? "" } });
    expect(result.status).toBe(1);
    expect(result.stdout).toBe("");
    expect(JSON.parse(result.stderr)).toEqual({ error: { code: "io_error", message: "run inside a Mast terminal" } });
  });
});

describe("presentation CLI read", () => {
  const LINES = { tab: 42, lines: ["alpha", "beta"] };
  const READ_REQUEST = String.raw`
kind, _, payload = sent[-1].rstrip(b"\x07").split(b";")[2].partition(b":")
request = json.loads(base64.b64decode(payload))
`;

  it("parses the target and the line count, default 100 and 1 to 1000", () => {
    assertions(`
def req(argv): return p.make_request(p.parse_args(argv))
assert req(["read", "#42"]) == {"target": "#42", "lines": 100}
assert req(["read", "--lines", "5", "#42"]) == {"target": "#42", "lines": 5}
assert req(["read", "--lines", "1000", "x"]) == {"target": "x", "lines": 1000}
assert req(["read", "--lines", "1", "x"]) == {"target": "x", "lines": 1}
`);
  });

  it("rejects a missing or empty target and a bad --lines with exit 2 before anything is sent", () => {
    assertions(`
import io
cases = [
    ["read"],
    ["read", ""],
    ["read", "   "],
    ["read", "--lines", "0", "#1"],
    ["read", "--lines", "1001", "#1"],
    ["read", "--lines", "1.5", "#1"],
    ["read", "--lines", "x", "#1"],
    ["read", "--lines", "-1", "#1"],
    ["read", "--lines", "", "#1"],
]
for argv in cases:
    before = len(sent)
    with contextlib.redirect_stderr(io.StringIO()):
        try:
            p.main(argv)
        except SystemExit as exit_:
            assert exit_.code == 2, (argv, exit_.code)
        else:
            raise AssertionError(("accepted", argv))
    assert len(sent) == before, argv
`, { MAST: "1" });
  });

  it("sends the read kind with the target and the line count", () => {
    const outcome = inProcess<Outcome & { request: unknown }>(`
${reply(JSON.stringify({ result: LINES }))}
out = run_main(["read", "--lines", "5", "#42"])
${READ_REQUEST}
assert kind == b"read", kind
print(json.dumps({**out, "request": request}))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 0, sent: 1, replyDirRemoved: true });
    expect(outcome.request).toEqual({ target: "#42", lines: 5 });
  });

  it("prints each line with a newline and no JSON, and nothing for zero lines", () => {
    const lines = inProcess(`
${reply(JSON.stringify({ result: LINES }))}
print(json.dumps(run_main(["read", "#42"])))
`, { MAST: "1" });
    expect(lines).toMatchObject({ status: 0, stderr: "", sent: 1, replyDirRemoved: true });
    expect(lines.stdout).toBe("alpha\nbeta\n");

    const none = inProcess(`
${reply(JSON.stringify({ result: { tab: 42, lines: [] } }))}
print(json.dumps(run_main(["read", "#42"])))
`, { MAST: "1" });
    expect(none).toMatchObject({ status: 0, stdout: "", stderr: "" });
  });

  it("passes each server error through unchanged with exit 1, including how the user turns reading on", () => {
    const cases: [string, string][] = [
      ["disabled", "reading another pane is off; the user can turn it on by running 'mast config set paneRead true' in a terminal"],
      ["no_match", "no running terminal tab matches the target"],
      ["ambiguous", "2 running terminal tabs match the target; use #<id>"],
      ["too_slow", "converting this tab's output took too long; a smaller --lines will not help"],
      ["io_error", "cannot parse settings.json: paneRead must be a boolean"],
    ];
    for (const [code, message] of cases) {
      const outcome = inProcess(`
${reply(JSON.stringify({ error: { code, message } }))}
print(json.dumps(run_main(["read", "#42"])))
`, { MAST: "1" });
      expect(outcome, code).toMatchObject({ status: 1, stdout: "", sent: 1, replyDirRemoved: true });
      expect(JSON.parse(outcome.stderr), code).toEqual({ error: { code, message } });
    }
  });

  it("ends with exit 0 and no error when the reader closes the pipe first, as with mast read | head", async () => {
    // run_main 은 표준 출력을 StringIO 로 바꾸므로, 실제 파이프에 쓰도록 main 을 직접 부른다.
    // 800 KB 의 회신은 자식 안에서 만든다. 인자로 넘기면 한 인자 한도(128 KiB)를 넘는다.
    const body = `
REPLY = json.dumps({"result": {"tab": 42, "lines": ["x" * 100] * 8000}})
sys.exit(p.main(["read", "#42"]))
`;
    const child = spawn("python3", ["-c", `${PRELUDE}\n${body}`, HELPER], {
      env: { PATH: process.env.PATH ?? "", MAST: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    // 자식이 쓰기 전에 읽는 쪽을 닫는다. 자식의 첫 쓰기는 EPIPE 를 받는다.
    child.stdout.destroy();
    let stderr = "";
    child.stderr.on("data", (chunk: Buffer) => (stderr += chunk.toString()));
    const status = await new Promise<number | null>((resolve) => child.on("close", resolve));
    expect(status).toBe(0);
    expect(stderr).toBe("");
  });

  it("writes the lines as UTF-8 bytes even when the stdout text encoding is not UTF-8", () => {
    const body = `
REPLY = json.dumps({"result": {"tab": 42, "lines": ["한글 줄", "beta"]}}, ensure_ascii=False)
sys.exit(p.main(["read", "#42"]))
`;
    const result = spawnSync("python3", ["-c", `${PRELUDE}\n${body}`, HELPER], {
      env: { PATH: process.env.PATH ?? "", MAST: "1", PYTHONIOENCODING: "ascii" },
      timeout: 30_000,
    });
    expect(result.error).toBeUndefined();
    expect(result.status, result.stderr.toString()).toBe(0);
    expect(result.stderr.toString()).toBe("");
    expect(result.stdout).toEqual(Buffer.from("한글 줄\nbeta\n", "utf8"));
  });

  it("times out with exit 1 and a read-specific message that says nothing was read", () => {
    const outcome = inProcess(`
ticks = iter([0.0, 0.0] + [100.0] * 5)
b.time.monotonic = lambda: next(ticks)
print(json.dumps(run_main(["read", "#42"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 1, stdout: "", sent: 1, replyDirRemoved: true });
    const error = JSON.parse(outcome.stderr).error;
    expect(error.code).toBe("timeout");
    expect(error.message).toContain("Nothing was read");
    expect(error.message).not.toContain("already taken effect");
  });

  it("turns a reply over 1 MiB into too_large with the read wording", () => {
    const outcome = inProcess(`
prefix = '{"result":{"tab":42,"lines":["'
suffix = '"]}}'
REPLY = prefix + "x" * (1024 * 1024 + 1 - len(prefix) - len(suffix)) + suffix
assert len(REPLY.encode()) == 1024 * 1024 + 1
print(json.dumps(run_main(["read", "#42"])))
`, { MAST: "1" });
    expect(outcome).toMatchObject({ status: 1, stdout: "", sent: 1, replyDirRemoved: true });
    expect(JSON.parse(outcome.stderr).error).toEqual({ code: "too_large", message: "read reply exceeds 1 MiB" });
  });
});

linuxSuite("Mast CLI through a pseudo-terminal", () => {
  it("agent는 붙여넣기와 Enter를 한 번에 보내고 일반 입력과 -l은 그대로 둔다", () => {
    const { home, cli } = installedHome("send");
    const send = (...args: string[]) => viaPty(["bash", cli, "send", ...args], home);
    const text = "검토 완료\n두 번째 줄 $(echo hi);";
    expect(send("--agent", "#42", text, "끝")).toMatchObject({
      status: 0, sends: [["#42", "\x1b[200~" + text + " 끝\x1b[201~\r"]],
    });
    expect(send("-l", "#42", text).sends).toEqual([["#42", text]]);
    expect(send("#42", "실행").sends).toEqual([["#42", "실행"], ["#42", "\r"]]);
  });

  it("agent는 구분자와 Enter를 포함한 UTF-8 바이트 수와 옵션을 전송 전에 확인한다", () => {
    const { home, cli } = installedHome("send-size");
    const send = (...args: string[]) => viaPty(["bash", cli, "send", ...args], home);
    const limit = "한".repeat(10918) + "a"; // 32 KiB - 13
    expect(send("--agent", "#42", limit).sends).toEqual([["#42", "\x1b[200~" + limit + "\x1b[201~\r"]]);
    for (const args of [
      ["--agent", "#42", limit + "a"], ["--agent", "#42", ""], ["--agent", "#42", "\x1b[201~"],
      ["--agent", "-l", "#42", "x"], ["--literal", "--agent", "#42", "x"], ["--agent", "#42"],
      ["--agent", "bad\x07", "x"], ["--agent", "#42", " \n"],
      ["--agent", "--receipt", "#42", "x"], ["--receipt", "--agent", "#42", "x"],
    ]) {
      expect(send(...args)).toMatchObject({ status: 2, sends: [], queries: [] });
    }
  });

  it("routes sends and queries to the tab shell across a nested controlling tty", () => {
    const { home } = installedHome("nested");
    const outcome = viaPty(["bash", "-c", `
      export MAST_SHELL_PID=$$
      script -qec 'mast send "#42" done && mast ls && mast layout' /dev/null </dev/null
      exit $?
    `], home, {
      env: { MAST: "1", MAST_TAB: "7", PATH: `${home}/.mast/bin:${process.env.PATH}` },
      replies: {
        "list-tabs": JSON.stringify({ self_tab: 7, tabs: [] }),
        presentation: JSON.stringify({ result: LAYOUT_RESULT }),
      },
    });

    expect(outcome.sends).toEqual([["#42", "done"], ["#42", "\r"]]);
    expect(outcome.queries.map(({ kind }) => kind)).toEqual(["list-tabs", "presentation"]);
    expect(outcome.status).toBe(0);
    expect(outcome.stdout).not.toContain("\x1b]777;");
  });

  it("reaches the app through the tty fallback and returns its result", () => {
    const { home } = installedHome("fallback");
    const outcome = viaPty(["python3", join(home, ".mast", "bin", "mast-presentation.py"), "layout"], home, {
      env: { MAST: "1", MAST_TAB: "7" },
      replies: { presentation: JSON.stringify({ result: LAYOUT_RESULT }) },
    });

    expect(outcome.status).toBe(0);
    expect(outcome.stderr).toBe("");
    expect(JSON.parse(outcome.stdout)).toEqual(LAYOUT_RESULT);
    expect(outcome.queries).toEqual([{ kind: "presentation", request: { action: "layout" } }]);
  });

  it("the assembled mast CLI routes layout, open and diff to the installed helper", () => {
    const { home, cli } = installedHome("assembled");
    const env = { MAST: "1", MAST_TAB: "7" };
    const replies = { presentation: JSON.stringify({ result: LAYOUT_RESULT }) };

    const layout = viaPty(["bash", cli, "layout"], home, { env, replies });
    expect(layout.status).toBe(0);
    expect(JSON.parse(layout.stdout)).toEqual(LAYOUT_RESULT);

    const open = viaPty(["bash", cli, "open", "--split", "3", "down", "--", "-notes.md"], home, { env, replies });
    expect(open.status).toBe(0);
    expect(open.queries[0]).toEqual({
      kind: "presentation",
      request: { action: "open", path: join(home, "-notes.md"), placement: { split: { pane: 3, direction: "down" } } },
    });

    const diff = viaPty(["bash", cli, "diff"], home, { env, replies });
    expect(diff.status).toBe(0);
    expect(diff.queries[0].request).toEqual({ action: "diff", path: home });
  });

  it("the assembled mast CLI routes read to the installed helper and prints its lines", () => {
    const { home, cli } = installedHome("read");
    const env = { MAST: "1", MAST_TAB: "7" };
    const replies = { read: JSON.stringify({ result: { tab: 42, lines: ["alpha", "beta"] } }) };

    const read = viaPty(["bash", cli, "read", "--lines", "5", "#42"], home, { env, replies });
    expect(read.status).toBe(0);
    expect(read.stdout).toBe("alpha\nbeta\n");
    expect(read.queries).toEqual([{ kind: "read", request: { target: "#42", lines: 5 } }]);

    const usage = viaPty(["bash", cli, "read"], home, { env });
    expect(usage.status).toBe(2);
    expect(usage.stderr).toContain("usage: mast read [--lines N] <target>");
    expect(usage.queries).toEqual([]);
  });

  it("the assembled ls adds an AGENT column before COMMAND and shows ? for a reply without agentStatus", () => {
    const { home, cli } = installedHome("agent");
    const env = { MAST: "1", MAST_TAB: "7" };
    const tabs = JSON.stringify({
      self_tab: 7,
      tabs: [
        { tab: 42, title: "shell", workspaceName: "work", status: "running", agentStatus: "needsInput" },
        { tab: 43, title: "old", workspaceName: "work", status: "exited" },
      ],
    });

    const ls = viaPty(["bash", cli, "ls"], home, { env, replies: { "list-tabs": tabs } });
    expect(ls.status).toBe(0);
    const [header, first, second] = ls.stdout.trimEnd().split("\n").map((line) => line.trim().split(/\s+/));
    expect(header).toEqual(["TAB", "TITLE", "WORKSPACE", "STATUS", "AGENT", "COMMAND"]);
    expect(first.slice(0, 5)).toEqual(["#42", "shell", "work", "running", "needsInput"]);
    expect(second.slice(0, 5)).toEqual(["#43", "old", "work", "exited", "?"]);
  });

  it("the assembled mast CLI rejects a missing path with exit 2 and sends nothing", () => {
    const { home, cli } = installedHome("usage");
    const outcome = viaPty(["bash", cli, "open"], home, { env: { MAST: "1", MAST_TAB: "7" } });

    expect(outcome.status).toBe(2);
    expect(outcome.stderr).toContain("usage: mast open [--pane ID | --split ID right|down] [--] <path>");
    expect(outcome.queries).toEqual([]);
  });

  it("설치된 CLI가 전송과 조회, 회신을 각각 한 번의 질의로 처리한다", () => {
    const { home, cli } = installedHome("delivery");
    const env = { MAST: "1", MAST_TAB: "7" };
    const response = (result: unknown) => ({ delivery: JSON.stringify({ result }) });
    const written = { id: "__REQUEST_ID__", from: 7, to: 42, delivery: "written", acknowledged: false, reply: null };
    const send = viaPty(["bash", cli, "send", "--receipt", "#42", "변경점", "검토"], home, { env, replies: response(written) });
    expect(send.status, send.stderr).toBe(0);
    const { id } = JSON.parse(send.stdout);
    expect(id).toMatch(/^[0-9a-f]{12}$/);
    expect(send.sends).toEqual([]);
    expect(send.queries).toEqual([{ kind: "delivery", request: { action: "send", id, target: "#42", text: "변경점 검토" } }]);
    const result = { ...written, id, acknowledged: true, reply: "검토 완료" };
    const ack = viaPty(["bash", cli, "ack", id, "검토", "완료"], home, {
      env: { ...env, MAST_TAB: "42" }, replies: response(result),
    });
    expect(ack.status, ack.stderr).toBe(0);
    expect(ack.queries).toEqual([{ kind: "delivery", request: { action: "ack", id, reply: "검토 완료" } }]);
    expect(ack.sends).toEqual([]);
    const status = viaPty(["bash", cli, "receipt", id], home, { env, replies: response(result) });
    expect(status.queries).toEqual([{ kind: "delivery", request: { action: "receipt", id } }]);
    expect(JSON.parse(status.stdout)).toEqual(result);
    const list = viaPty(["bash", cli, "receipt"], home, { env, replies: response({ receipts: [result] }) });
    expect(JSON.parse(list.stdout)).toEqual({ receipts: [result] });
    const mixed = viaPty(["bash", cli, "send", "-l", "--receipt", "#42", "no"], home, { env });
    expect(mixed).toMatchObject({ status: 2, sends: [], queries: [] });
  });

  it("keeps the ls and send contracts in the assembled CLI", () => {
    const { home, cli } = installedHome("regression");
    const env = { MAST: "1", MAST_TAB: "7" };
    const tabs = JSON.stringify({ self_tab: 7, tabs: [{ tab: 42, title: "shell", workspaceName: "work", status: "idle" }] });

    const ls = viaPty(["bash", cli, "ls"], home, { env, replies: { "list-tabs": tabs } });
    expect(ls.status).toBe(0);
    expect(ls.queries.map((query) => query.kind)).toEqual(["list-tabs"]);
    expect(ls.stdout).toContain("#42");
    expect(ls.stdout).toContain("shell");

    const send = viaPty(["bash", cli, "send", "#42", "hi"], home, { env });
    expect(send.status).toBe(0);
    expect(send.sends).toEqual([
      ["#42", "hi"],
      ["#42", "\r"],
    ]);
  });
});

describe("presentation CLI installed help and id", () => {
  it.skipIf(process.platform === "win32")("lists the presentation commands and says how mast open differs from mast-open", () => {
    const { home, cli } = installedHome("help");
    const help = spawnSync("bash", [cli, "--help"], { encoding: "utf8", env: { HOME: home, PATH: process.env.PATH ?? "" }, timeout: 10_000 });

    expect(help.status).toBe(0);
    expect(help.stdout).toContain("\n  mast layout");
    expect(help.stdout).toContain("\n  mast open [--pane ID | --split ID right|down] [--] <path>\n");
    expect(help.stdout).toContain("show a file in a Mast viewer pane (mast-open opens Windows apps instead)");
    expect(help.stdout).toContain("\n  mast ls ");
    expect(help.stdout).toContain("\n  mast read [--lines N] <target>");
    expect(help.stdout).toContain("\n  mast id ");
  });

  it.skipIf(process.platform === "win32")("prints MAST_TAB from the assembled id command", () => {
    const { home, cli } = installedHome("id");
    const id = spawnSync("bash", [cli, "id"], { encoding: "utf8", env: { HOME: home, PATH: process.env.PATH ?? "", MAST_TAB: "7" }, timeout: 10_000 });

    expect(id.status).toBe(0);
    expect(id.stdout).toBe("7\n");
  });
});
