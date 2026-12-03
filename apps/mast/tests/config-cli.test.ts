// @vitest-environment node

import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { assembleSetupScript, setupVersion } from "./setup-script";

const ROOT = mkdtempSync(join(tmpdir(), "mast-config-cli-test-"));
const HELPER = resolve(dirname(fileURLToPath(import.meta.url)), "../../../scripts/wsl/mast-config.py");
const PYTHON = "python3";

// Python은 테스트용 경로를 명시적으로 주입한 import harness에서만 호출한다. 실제 CLI
// 경로 해석(PowerShell/wslpath)은 이 파일이 건드리지 않으며 --help만 별도로 검증한다.
const HARNESS = String.raw`
import importlib.util
import json
import pathlib
import sys

helper, encoded_args, settings_path, operation = sys.argv[1:5]
# 선택 인자: 터미널 질문에 대한 답. 없으면 질문 경로를 실제 stdin 에 맡긴다 (파이프면 묻지 않는다).
answer = sys.argv[5] if len(sys.argv) > 5 else None
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("mast_config_test", helper)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
if operation == "help":
    print(module.HELP)
    raise SystemExit(0)
ask = None if answer is None else (lambda question: answer)
try:
    result = module.execute(json.loads(encoded_args), pathlib.Path(settings_path), ask)
except Exception as exc:
    print("EXC:" + type(exc).__name__ + ":" + str(exc))
    raise SystemExit(0)
print("OK:" + repr(result))
`;

type Invocation = {
  status: number | null;
  stdout: string;
  stderr: string;
};

function fixture(): string {
  return join(mkdtempSync(join(ROOT, "case-")), "settings.json");
}

type InvokeOptions = {
  // 터미널 질문의 답. 지정하면 그 답을 주고, 생략하면 질문하지 않는 파이프 stdin 이 된다.
  answer?: string;
  // 에이전트 설정 파일을 찾는 홈. 테마 테스트는 실제 홈을 절대 건드리지 않도록 항상 지정한다.
  home?: string;
};

function invoke(args: string[], path: string, options: InvokeOptions = {}): Invocation {
  const argv = ["-c", HARNESS, HELPER, JSON.stringify(args), path, "execute"];
  if (options.answer !== undefined) argv.push(options.answer);
  const result = spawnSync(PYTHON, argv, {
    encoding: "utf8",
    timeout: 5_000,
    env: options.home === undefined ? process.env : { ...process.env, HOME: options.home },
  });
  if (result.error) throw result.error;
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function help(): Invocation {
  const result = spawnSync(PYTHON, [HELPER, "--help"], {
    encoding: "utf8",
    timeout: 5_000,
  });
  if (result.error) throw result.error;
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function moduleHelp(): Invocation {
  const result = spawnSync(
    PYTHON,
    ["-c", HARNESS, HELPER, "[]", fixture(), "help"],
    { encoding: "utf8", timeout: 5_000 },
  );
  if (result.error) throw result.error;
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function writeSettings(path: string, value: unknown): void {
  writeFileSync(path, JSON.stringify(value, null, 2) + "\n");
}

function readSettings(path: string): Record<string, unknown> {
  return JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>;
}

function expectFailure(result: Invocation): void {
  expect(result.status).toBe(0);
  expect(result.stdout).toContain("EXC:");
  expect(result.stdout).not.toContain("OK:");
}

function expectSuccess(result: Invocation): void {
  expect(result.status).toBe(0);
  expect(result.stdout).toContain("OK:");
  expect(result.stdout).not.toContain("EXC:");
}

afterAll(() => rmSync(ROOT, { recursive: true, force: true }));

describe.skipIf(process.platform !== "linux")("mast config helper", () => {
  it("round-trips browser.enabled without changing remote settings", () => {
    const path = fixture();
    writeFileSync(path, JSON.stringify({remote: {port: 7441}}));
    expect(invoke(["set", "browser.enabled", "false"], path).stdout).toContain("OK:");
    expect(JSON.parse(readFileSync(path, "utf8"))).toEqual({remote: {port: 7441}, browser: {enabled: false}});
    expect(invoke(["get", "browser.enabled"], path).stdout).toContain('"saved": false');
    expect(invoke(["reset", "browser"], path).stdout).toContain("OK:");
    expect(JSON.parse(readFileSync(path, "utf8"))).toEqual({remote: {port: 7441}});
    expect(invoke(["set", "browser.enabled", "yes"], path).stdout).toContain("EXC:");
  });

  it("defaults agentEval to true and adds enabled when setting it on its own", () => {
    const path = fixture();
    expect(invoke(["get", "browser.agentEval"], path).stdout).toContain('"default": true');
    expectSuccess(invoke(["set", "browser.agentEval", "false"], path));
    expect(readSettings(path)).toEqual({browser: {enabled: true, agentEval: false}});
    expect(invoke(["get", "browser.agentEval"], path).stdout).toContain('"saved": false');
  });

  it("resets nested browser fields independently and rejects invalid agentEval", () => {
    const path = fixture();
    writeSettings(path, {
      remote: {port: 7441},
      browser: {enabled: false, agentEval: false, future: {keep: true}},
    });

    expectSuccess(invoke(["reset", "browser.enabled"], path));
    expect(readSettings(path)).toEqual({
      remote: {port: 7441},
      browser: {enabled: true, agentEval: false, future: {keep: true}},
    });
    expectSuccess(invoke(["reset", "browser.agentEval"], path));
    expect(readSettings(path)).toEqual({
      remote: {port: 7441},
      browser: {enabled: true, future: {keep: true}},
    });

    writeSettings(path, {browser: {enabled: true, agentEval: "no"}});
    const original = readFileSync(path, "utf8");
    expectFailure(invoke(["get", "browser.agentEval"], path));
    expect(readFileSync(path, "utf8")).toBe(original);

    writeSettings(path, {remote: {port: 7441}, browser: {enabled: false, agentEval: false}});
    expectSuccess(invoke(["reset", "browser"], path));
    expect(readSettings(path)).toEqual({remote: {port: 7441}});
  });

  it("removes browser.enabled overrides without creating an empty browser setting", () => {
    const path = fixture();
    writeSettings(path, {remote: {port: 7441}});
    expectSuccess(invoke(["reset", "browser.enabled"], path));
    expect(readSettings(path)).toEqual({remote: {port: 7441}});

    writeSettings(path, {browser: {enabled: false}});
    expectSuccess(invoke(["reset", "browser.enabled"], path));
    expect(readSettings(path)).toEqual({});

    writeSettings(path, {browser: {enabled: false, agentEval: false, future: {keep: true}}});
    expectSuccess(invoke(["reset", "browser.enabled"], path));
    expect(readSettings(path)).toEqual({browser: {enabled: true, agentEval: false, future: {keep: true}}});
  });

  it("exposes help without resolving a Windows path", () => {
    const result = help();
    const exported = moduleHelp();
    expect(result.status).toBe(0);
    expect(result.stderr).toBe("");
    expect(result.stdout).toContain("mast config set remote");
    expect(result.stdout).toContain("mast config set showTabIds");
    expect(result.stdout).toContain("mast config set browser.agentEval");
    expect(result.stdout).toContain("mast config set autoResume <true|false>");
    expect(result.stdout).toContain("Applied after app restart.");
    expect(result.stdout).toContain("mast config set paneRead <true|false>");
    expect(result.stdout).toContain("Applied to the next read request, no restart.");
    expect(result.stdout).toContain("Turning it on asks for confirmation in a terminal and is refused otherwise.");
    expect(result.stdout).toContain("enabled and agentEval default to true");
    expect(result.stdout).toContain("reset <key>");
    expect(result.stdout).not.toMatch(/\x1b/);
    expect(exported.status).toBe(0);
    expect(exported.stdout).toContain("mast config set remote");
  });

  it("shows saved values, defaults, path, and help for no arguments", () => {
    const path = fixture();
    writeSettings(path, { future: { enabled: true }, fontSize: 15 });
    const result = invoke([], path);
    expectSuccess(result);
    expect(result.stdout).toContain("Saved overrides");
    expect(result.stdout).toContain("fontSize");
    expect(result.stdout).toContain("15");
    expect(result.stdout).toContain("future");
    expect(result.stdout).toContain(path);
    expect(result.stdout).toContain("Built-in defaults");
    expect(result.stdout).toContain("showTabIds");
    expect(result.stdout).toContain("usage:");
    expect(result.stdout).toContain("not running state");
  });

  it("sets scalar values, accepts quoted argv strings, and preserves unknown fields", () => {
    const path = fixture();
    writeSettings(path, {
      future: { keep: [1, "two"] },
      fontSize: null,
      log: null,
      remote: { port: 7331, futurePortSetting: { keep: true } },
    });
    expectSuccess(invoke(["set", "fontFamily", "Consolas, 'Cascadia Mono', monospace"], path));
    expectSuccess(invoke(["set", "fontSize", "24"], path));
    expectSuccess(invoke(["set", "log", "true"], path));
    expectSuccess(invoke(["set", "showTabIds", "false"], path));
    expectSuccess(invoke(["set", "highlightLanguages", '["python","rust"]'], path));
    const saved = readSettings(path);
    expect(saved.fontFamily).toBe("Consolas, 'Cascadia Mono', monospace");
    expect(saved.fontSize).toBe(24);
    expect(saved.log).toBe(true);
    expect(saved.showTabIds).toBe(false);
    expect(saved.highlightLanguages).toEqual(["python", "rust"]);
    expect(saved.future).toEqual({ keep: [1, "two"] });
    expect(saved.remote).toEqual({ port: 7331, futurePortSetting: { keep: true } });
  });

  it("round-trips showTabIds through get and reset without touching other keys", () => {
    const path = fixture();
    writeSettings(path, { future: "keep", showTabIds: true });
    expectSuccess(invoke(["set", "showTabIds", "false"], path));
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: false });

    const queried = invoke(["get", "showTabIds"], path);
    expectSuccess(queried);
    expect(queried.stdout).toContain('"saved": false');
    expect(queried.stdout).toContain('"default": true');

    expectSuccess(invoke(["reset", "showTabIds"], path));
    expect(readSettings(path)).toEqual({ future: "keep" });
  });

  it("round-trips autoResume as a strict boolean without touching other keys", () => {
    const path = fixture();
    writeSettings(path, { future: "keep", showTabIds: true });
    const defaulted = invoke(["get", "autoResume"], path);
    expectSuccess(defaulted);
    expect(defaulted.stdout).toContain('"default": false');
    expectSuccess(invoke(["set", "autoResume", "true"], path));
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true, autoResume: true });
    expect(invoke(["get", "autoResume"], path).stdout).toContain('"saved": true');
    expectSuccess(invoke(["set", "autoResume", "false"], path));
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true, autoResume: false });
    expectSuccess(invoke(["reset", "autoResume"], path));
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true });
  });

  it("treats a null autoResume as unset and rejects other values without replacing the file", () => {
    const path = fixture();
    writeSettings(path, { autoResume: null, future: "keep" });
    expect(invoke(["get", "autoResume"], path).stdout).toContain('"saved": null');
    for (const value of ["yes", "1", "True", "null"]) {
      expectFailure(invoke(["set", "autoResume", value], path));
    }
    expect(readSettings(path)).toEqual({ autoResume: null, future: "keep" });

    writeFileSync(path, '{"autoResume": "true"}');
    const before = readFileSync(path);
    expectFailure(invoke(["get", "autoResume"], path));
    expect(readFileSync(path)).toEqual(before);
  });

  it("round-trips paneRead, applies at once without a restart prompt, and keeps unknown fields", () => {
    const path = fixture();
    writeSettings(path, { future: "keep", showTabIds: true });
    const defaulted = invoke(["get", "paneRead"], path);
    expectSuccess(defaulted);
    expect(defaulted.stdout).toContain('"default": false');

    const enabled = invoke(["set", "paneRead", "true"], path, { answer: "y" });
    expectSuccess(enabled);
    expect(enabled.stdout).toContain("paneRead applies to the next read request; no restart is needed.");
    expect(enabled.stdout).not.toContain("Restart mast fully");
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true, paneRead: true });
    expect(invoke(["get", "paneRead"], path).stdout).toContain('"saved": true');

    expectSuccess(invoke(["set", "paneRead", "false"], path));
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true, paneRead: false });

    const reset = invoke(["reset", "paneRead"], path);
    expectSuccess(reset);
    expect(reset.stdout).not.toContain("Restart mast fully");
    expect(readSettings(path)).toEqual({ future: "keep", showTabIds: true });
  });

  it("saves paneRead true only after a yes in the terminal and leaves the file alone on refusal", () => {
    const path = fixture();
    for (const answer of ["", "n", "no", "sure"]) {
      const refused = invoke(["set", "paneRead", "true"], path, { answer });
      expectSuccess(refused);
      expect(refused.stdout).toContain("paneRead was not changed.");
      expect(existsSync(path), `answer ${JSON.stringify(answer)}`).toBe(false);
    }

    writeSettings(path, { future: "keep" });
    const before = readFileSync(path);
    expectSuccess(invoke(["set", "paneRead", "true"], path, { answer: "n" }));
    expect(readFileSync(path)).toEqual(before);

    const accepted = invoke(["set", "paneRead", "true"], path, { answer: " Yes " });
    expectSuccess(accepted);
    expect(accepted.stdout).toContain("paneRead applies to the next read request; no restart is needed.");
    expect(readSettings(path)).toEqual({ future: "keep", paneRead: true });
  });

  it("refuses paneRead without a terminal before any settings file is read or written", () => {
    // 이 실행은 파이프 표준 입력이다. Windows 경로를 찾기 전에 거부하므로 설정 파일 경로가 필요 없다.
    const result = spawnSync(PYTHON, [HELPER, "set", "paneRead", "true"], { encoding: "utf8", timeout: 5_000 });
    expect(result.status).toBe(1);
    expect(result.stdout).toBe("");
    expect(result.stderr).toContain("paneRead can only be turned on from a terminal");
  });

  it("turns paneRead off and resets it without asking", () => {
    const path = fixture();
    writeSettings(path, { paneRead: true, future: 1 });
    // 묻지 않는 명령이므로 답을 주지 않는다. 묻는다면 파이프 입력이라 거부되어 값이 그대로 남는다.
    expectSuccess(invoke(["set", "paneRead", "false"], path));
    expect(readSettings(path)).toEqual({ paneRead: false, future: 1 });

    writeSettings(path, { paneRead: true, future: 1 });
    const reset = invoke(["reset", "paneRead"], path);
    expectSuccess(reset);
    expect(reset.stdout).not.toContain("paneRead was not changed.");
    expect(readSettings(path)).toEqual({ future: 1 });
  });

  it("treats a null paneRead as unset and rejects other values without replacing the file", () => {
    const path = fixture();
    writeSettings(path, { paneRead: null, future: "keep" });
    expect(invoke(["get", "paneRead"], path).stdout).toContain('"saved": null');
    for (const value of ["yes", "1", "True", "null"]) {
      expectFailure(invoke(["set", "paneRead", value], path));
    }
    expect(readSettings(path)).toEqual({ paneRead: null, future: "keep" });

    // 검증은 파일 전체에 걸린다: paneRead 가 잘못되면 다른 키의 저장도 실패하고 파일은 그대로다.
    writeFileSync(path, '{"paneRead": "true"}');
    const before = readFileSync(path);
    expectFailure(invoke(["get", "paneRead"], path));
    expectFailure(invoke(["set", "fontSize", "20"], path));
    expect(readFileSync(path)).toEqual(before);
  });

  it("uses explicit remote default, custom ports, remote.port, and false removal", () => {
    const path = fixture();
    writeSettings(path, {
      future: "keep",
      remote: { port: 9444, future: "preserve" },
    });
    expectSuccess(invoke(["set", "remote"], path));
    expect(readSettings(path).remote).toEqual({ port: 7331, future: "preserve" });
    const custom = invoke(["set", "remote", "true", "--port", "9555"], path);
    expectSuccess(custom);
    expect(custom.stdout).toContain("Plain HTTP");
    expect(readSettings(path).remote).toEqual({ port: 9555, future: "preserve" });
    expectSuccess(invoke(["set", "remote.port", "9666"], path));
    expect(readSettings(path).remote).toEqual({ port: 9666, future: "preserve" });
    expectSuccess(invoke(["set", "remote", "false"], path));
    expect(readSettings(path)).toEqual({ future: "keep" });
  });

  it("rejects false plus a port, unknown mutations, and reset remote.port", () => {
    const path = fixture();
    writeSettings(path, { remote: { port: 7331, future: true }, keep: 1 });
    const before = readFileSync(path);
    for (const args of [
      ["set", "remote", "false", "--port", "7331"],
      ["set", "future", "2"],
      ["reset", "future"],
      ["reset", "remote.port"],
    ]) {
      expectFailure(invoke(args, path));
      expect(readFileSync(path)).toEqual(before);
    }
    expect(existsSync(path + ".lock")).toBe(false);
  });

  it("rejects invalid original files without replacing them, including reset", () => {
    const invalid = [
      "[1,2,3]",
      '{"fontSize": 200}',
      '{"remote": {"future": true}}',
      '{"highlightLanguages": ["pyton"]}',
      '{"fontFamily": "   "}',
      '{"showTabIds": "yes"}',
      '{"future": NaN}',
      '{"future": 1e999}',
      '{"remote": {"port": 7331, "port": 7444}}',
      '{"future": "\\ud800"}',
    ];
    for (const text of invalid) {
      const path = fixture();
      writeFileSync(path, text);
      const before = readFileSync(path);
      expectFailure(invoke(["get"], path));
      expectFailure(invoke(["reset", "fontSize"], path));
      expect(readFileSync(path)).toEqual(before);
      expect(existsSync(path + ".lock")).toBe(false);
    }
  });

  it("accepts nullable known fields and rejects invalid command values without creating a file", () => {
    const path = fixture();
    writeSettings(path, {
      fontFamily: null,
      fontSize: null,
      highlightLanguages: null,
      log: null,
      showTabIds: null,
      remote: null,
      future: "keep",
    });
    expectFailure(invoke(["set", "fontSize", "5"], path));
    expectFailure(invoke(["set", "log", "yes"], path));
    expectFailure(invoke(["set", "showTabIds", "yes"], path));
    expectFailure(invoke(["set", "highlightLanguages", '["go"]'], path));
    expect(readSettings(path).future).toBe("keep");

    const pristine = fixture();
    for (const args of [
      ["set", "fontSize", "73"],
      ["set", "remote", "false", "--port", "1024"],
      ["set", "unknown", "value"],
      ["reset", "unknown"],
    ]) {
      expectFailure(invoke(args, pristine));
      expect(existsSync(pristine)).toBe(false);
      expect(existsSync(pristine + ".lock")).toBe(false);
    }
  });

  it("escapes terminal control bytes in get output and preserves the source", () => {
    const path = fixture();
    writeSettings(path, { future: "\u001b[31mred", fontSize: 13 });
    const result = invoke(["get"], path);
    expectSuccess(result);
    expect(result.stdout).not.toContain("\u001b");
    expect(result.stdout).toContain("\\u001b");
    expect(readSettings(path).future).toBe("\u001b[31mred");
  });

  it("fails immediately for a busy lock and releases its lock after a write failure", () => {
    const path = fixture();
    writeSettings(path, { fontSize: 13 });
    mkdirSync(path + ".lock");
    const before = readFileSync(path);
    expectFailure(invoke(["set", "fontSize", "14"], path));
    expect(readFileSync(path)).toEqual(before);
    expect(lstatSync(path + ".lock").isDirectory()).toBe(true);
    rmSync(path + ".lock", { recursive: true, force: true });

    writeFileSync(path, '{"fontSize": 200}');
    expectFailure(invoke(["reset", "fontSize"], path));
    expect(existsSync(path + ".lock")).toBe(false);
  });

  it("rejects symlink, directory, and oversized targets before reading or replacing", () => {
    const symlinkPath = fixture();
    const target = symlinkPath + ".target";
    writeFileSync(target, '{"fontSize": 13}\n');
    symlinkSync(target, symlinkPath);
    expectFailure(invoke(["set", "fontSize", "14"], symlinkPath));
    expect(readFileSync(target, "utf8")).toBe('{"fontSize": 13}\n');

    const directoryPath = fixture();
    mkdirSync(directoryPath);
    expectFailure(invoke(["set", "fontSize", "14"], directoryPath));

    const oversizedPath = fixture();
    writeFileSync(oversizedPath, "x".repeat(1024 * 1024 + 1));
    const before = readFileSync(oversizedPath);
    expectFailure(invoke(["reset", "fontSize"], oversizedPath));
    expect(readFileSync(oversizedPath).equals(before)).toBe(true);
  });

  it("preserves the original mode through atomic replacement", () => {
    const path = fixture();
    writeSettings(path, { fontSize: 13 });
    chmodSync(path, 0o640);
    expectSuccess(invoke(["set", "fontSize", "14"], path));
    expect(lstatSync(path).mode & 0o777).toBe(0o640);
  });

  it("resets overrides and accepts both port boundaries without enabling remote implicitly", () => {
    const path = fixture();
    expectSuccess(invoke([], path));
    expect(existsSync(path)).toBe(false);
    for (const port of ["1024", "65535"]) {
      expectSuccess(invoke(["set", "remote", "--port", port], path));
      expect(readSettings(path).remote).toEqual({ port: Number(port) });
    }
    expectSuccess(invoke(["set", "fontSize", "15"], path));
    expectSuccess(invoke(["reset", "fontSize"], path));
    expect(readSettings(path).fontSize).toBeUndefined();
    expectSuccess(invoke(["reset", "remote"], path));
    expect(readSettings(path)).toEqual({});
  });

  it("preserves the original and removes its temporary file when replacement fails", () => {
    const path = fixture();
    writeSettings(path, { fontSize: 13 });
    const before = readFileSync(path);
    const failingHarness = HARNESS.replace(
      "try:\n    result = module.execute",
      'def fail_replace(*args):\n    raise OSError("injected replace failure")\nmodule.os.replace = fail_replace\ntry:\n    result = module.execute',
    );
    const result = spawnSync(PYTHON, ["-c", failingHarness, HELPER, '["set","fontSize","14"]', path, "execute"], {
      encoding: "utf8", timeout: 5_000,
    });
    if (result.error) throw result.error;
    expectFailure(result);
    expect(result.stdout).toContain("injected replace failure");
    expect(readFileSync(path)).toEqual(before);
    expect(readdirSync(dirname(path))).toEqual(["settings.json"]);
  });

  it("installs the embedded helper and routes config argv without terminal control sequences", () => {
    const expanded = assembleSetupScript();
    expect(expanded).toContain(`.setup-v${setupVersion()}`);
    // 임베드 파일로 커진 스크립트는 인자 하나의 커널 한도(128 KiB)를 넘으므로 stdin 으로 넘긴다.
    expect(spawnSync("bash", ["-n"], { input: expanded, encoding: "utf8", timeout: 5_000 }).status).toBe(0);
    const install = expanded.slice(expanded.indexOf('cat > "$CLI.tmp"'), expanded.indexOf("# --- 3. mast-send.sh"));
    const home = dirname(fixture());
    const bin = join(home, ".mast", "bin");
    mkdirSync(bin, { recursive: true });
    const cli = join(bin, "mast");
    const helper = join(bin, "mast-config.py");
    const env: NodeJS.ProcessEnv = { ...process.env, HOME: home, MAST_HOME: join(home, ".mast"), CLI: cli, CONFIG: helper };
    delete env.BASH_ENV;
    const installed = spawnSync("bash", ["--noprofile", "--norc", "-s"], {
      input: "log() { :; }\n" + install, env, encoding: "utf8", timeout: 5_000,
    });
    expect(installed.status, installed.stderr).toBe(0);
    expect(readFileSync(helper, "utf8")).toBe(readFileSync(HELPER, "utf8"));
    const helpResult = spawnSync("bash", [cli, "config", "--help"], { env, encoding: "utf8", timeout: 5_000 });
    expect(helpResult.status, helpResult.stderr).toBe(0);
    expect(helpResult.stdout).toContain("mast config set remote");
    expect(helpResult.stdout).not.toContain("\x1b");
    writeFileSync(helper, "import json, sys\nprint(json.dumps(sys.argv[1:]))\n");
    const args = ["set", "fontFamily", "Consolas, 'Cascadia Mono'; $(not-a-command)"];
    const routed = spawnSync("bash", [cli, "config", ...args], { env, encoding: "utf8", timeout: 5_000 });
    expect(routed.status, routed.stderr).toBe(0);
    expect(JSON.parse(routed.stdout)).toEqual(args);
  });
});

// 에이전트 테마 파일 경로(홈 기준). 테스트는 임시 홈에서만 읽고 쓴다.
const claudeSettings = (home: string) => join(home, ".claude", "settings.json");
const antigravitySettings = (home: string) => join(home, ".gemini", "antigravity-cli", "settings.json");

function tempHome(): string {
  return mkdtempSync(join(ROOT, "home-"));
}

function seedAgents(home: string, claude: unknown, antigravity?: unknown): void {
  mkdirSync(join(home, ".claude"), { recursive: true });
  writeFileSync(claudeSettings(home), typeof claude === "string" ? claude : JSON.stringify(claude, null, 2) + "\n");
  if (antigravity !== undefined) {
    mkdirSync(join(home, ".gemini", "antigravity-cli"), { recursive: true });
    writeFileSync(antigravitySettings(home), typeof antigravity === "string" ? antigravity : JSON.stringify(antigravity, null, 2) + "\n");
  }
}

describe.skipIf(process.platform !== "linux")("mast config theme", () => {
  it("sets, gets, and resets theme without touching other keys, with dark as the default", () => {
    const home = tempHome();
    const path = fixture();
    writeSettings(path, { future: "keep" });

    expectSuccess(invoke(["set", "theme", "light"], path, { home }));
    expect(readSettings(path)).toEqual({ future: "keep", theme: "light" });
    const queried = invoke(["get", "theme"], path, { home });
    expectSuccess(queried);
    expect(queried.stdout).toContain('"saved": "light"');
    expect(queried.stdout).toContain('"default": "dark"');

    expectSuccess(invoke(["reset", "theme"], path, { home }));
    expect(readSettings(path)).toEqual({ future: "keep" });
  });

  it("rejects values other than dark and light without replacing the file", () => {
    const home = tempHome();
    const path = fixture();
    writeSettings(path, { theme: "dark", future: 1 });
    const before = readFileSync(path, "utf8");
    for (const value of ["Light", "auto", "", "null", "dark-daltonized"]) {
      expectFailure(invoke(["set", "theme", value], path, { home }));
    }
    expect(readFileSync(path, "utf8")).toBe(before);
  });

  it("treats a null theme as unset in get and keeps it readable by the app", () => {
    const home = tempHome();
    const path = fixture();
    writeSettings(path, { theme: null });
    const queried = invoke(["get", "theme"], path, { home });
    expectSuccess(queried);
    expect(queried.stdout).toContain('"saved": null');
    expect(queried.stdout).toContain('"default": "dark"');
  });

  it("does not ask or change agent files when the input is not a terminal", () => {
    const home = tempHome();
    seedAgents(home, { theme: "dark" }, { colorScheme: "terminal" });
    const claudeBefore = readFileSync(claudeSettings(home), "utf8");
    const antigravityBefore = readFileSync(antigravitySettings(home), "utf8");

    const result = invoke(["set", "theme", "light"], fixture(), { home });
    expectSuccess(result);
    expect(result.stdout).toContain("Run this command in a terminal to be asked");
    expect(result.stdout).not.toContain("[y/N]");
    expect(readFileSync(claudeSettings(home), "utf8")).toBe(claudeBefore);
    expect(readFileSync(antigravitySettings(home), "utf8")).toBe(antigravityBefore);
  });

  it("changes agent themes to match only after a yes, and keeps the saved theme on refusal", () => {
    const home = tempHome();
    seedAgents(home, { theme: "dark", model: "kept" }, { colorScheme: "solarized dark" });
    const path = fixture();

    const refused = invoke(["set", "theme", "light"], path, { home, answer: "" });
    expectSuccess(refused);
    expect(refused.stdout).toContain("Agent themes were not changed.");
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "dark", model: "kept" });
    expect(readSettings(path)).toEqual({ theme: "light" });

    const accepted = invoke(["set", "theme", "light"], path, { home, answer: "yes" });
    expectSuccess(accepted);
    expect(accepted.stdout).toContain('Claude Code: changed theme "dark" -> "light"');
    expect(accepted.stdout).toContain('Antigravity CLI: changed colorScheme "solarized dark" -> "solarized light"');
    expect(accepted.stdout).toContain("Codex: no light/dark theme setting");
    expect(accepted.stdout).toContain("Restart mast fully");
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "light", model: "kept" });
    expect(readSettings(antigravitySettings(home))).toEqual({ colorScheme: "solarized light" });
  });

  it("applies the same side to agents on reset, which means dark", () => {
    const home = tempHome();
    seedAgents(home, { theme: "light" }, { colorScheme: "light" });
    expectSuccess(invoke(["reset", "theme"], fixture(), { home, answer: "y" }));
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "dark" });
    expect(readSettings(antigravitySettings(home))).toEqual({ colorScheme: "dark" });
  });

  it("follows the value rules: only the opposite word changes, and anything else is left alone", () => {
    const cases: Array<[unknown, string, unknown, string]> = [
      // [현재 값, 목표 쪽, 기대 값, 설명]
      ["dark-daltonized", "light", "light-daltonized", "a suffix keeps its shape"],
      ["light-ansi", "dark", "dark-ansi", "the opposite word is swapped back"],
      ["light", "light", "light", "already the same side"],
      ["auto", "light", "auto", "auto is not a dark or light value"],
      ["custom:dark-mine", "light", "custom:dark-mine", "custom slugs are never touched"],
      ["terminal", "light", "terminal", "terminal is not a dark or light value"],
      ["tokyo night", "light", "tokyo night", "a named theme without the words stays"],
      [42, "light", 42, "a non-string value is left alone"],
    ];
    for (const [current, target, expected, why] of cases) {
      const home = tempHome();
      seedAgents(home, { theme: current, keep: true });
      expectSuccess(invoke(["set", "theme", target], fixture(), { home, answer: "y" }));
      expect(readSettings(claudeSettings(home)).theme, why).toEqual(expected);
      expect(readSettings(claudeSettings(home)).keep, why).toBe(true);
    }
  });

  it("writes the target as an explicit Claude Code key when it is missing, but leaves a missing Antigravity key alone", () => {
    const home = tempHome();
    // 옛 ~/.claude.json 은 Claude Code 가 키 없을 때 읽는 값이지만, mast 는 읽지도 고치지도 않는다.
    writeFileSync(join(home, ".claude.json"), '{"theme": "light"}\n');
    seedAgents(home, { model: "kept" });
    const result = invoke(["set", "theme", "light"], fixture(), { home, answer: "y" });
    expectSuccess(result);
    expect(result.stdout).toContain('Claude Code: changed theme unset -> "light"');
    expect(readSettings(claudeSettings(home))).toEqual({ model: "kept", theme: "light" });
    expect(result.stdout).toContain("Antigravity CLI: settings file not found");
    expect(existsSync(antigravitySettings(home))).toBe(false);
    expect(readFileSync(join(home, ".claude.json"), "utf8")).toBe('{"theme": "light"}\n');

    seedAgents(home, { model: "kept" });
    const dark = invoke(["set", "theme", "dark"], fixture(), { home, answer: "y" });
    expect(dark.stdout).toContain('Claude Code: changed theme unset -> "dark"');
    expect(readSettings(claudeSettings(home))).toEqual({ model: "kept", theme: "dark" });

    seedAgents(home, { theme: "dark" }, { other: true });
    expectSuccess(invoke(["set", "theme", "light"], fixture(), { home, answer: "y" }));
    expect(readSettings(antigravitySettings(home))).toEqual({ other: true });
  });

  it("does not overwrite an agent file that changed between mast's read and its replacement", () => {
    const home = tempHome();
    seedAgents(home, { theme: "dark", model: "kept" });
    const path = fixture();
    // 읽은 뒤 에이전트가 같은 파일을 저장한 상황: retheme 직전에 다른 크기의 내용으로 바꾼다.
    const racing = HARNESS.replace(
      "try:\n    result = module.execute",
      "original = module.retheme\n" +
        "def racing(current, target):\n" +
        "    pathlib.Path(pathlib.Path.home(), '.claude', 'settings.json').write_text('{\"theme\": \"dark\", \"model\": \"agent saved this\"}\\n')\n" +
        "    return original(current, target)\n" +
        "module.retheme = racing\n" +
        "try:\n    result = module.execute",
    );
    const result = spawnSync(PYTHON, ["-c", racing, HELPER, '["set","theme","light"]', path, "execute", "y"], {
      encoding: "utf8", timeout: 5_000, env: { ...process.env, HOME: home },
    });
    if (result.error) throw result.error;
    expectSuccess({ status: result.status, stdout: result.stdout, stderr: result.stderr });
    expect(result.stdout).toContain("Claude Code: failed (settings changed while mast was updating them); nothing changed");
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "dark", model: "agent saved this" });
    expect(readSettings(path)).toEqual({ theme: "light" });
  });

  it("keeps an agent save that lands while the temporary copy is being fsynced, and removes the copy", () => {
    const home = tempHome();
    seedAgents(home, { theme: "dark", model: "kept" });
    const path = fixture();
    // 임시 파일을 fsync 하는 순간에 에이전트가 같은 파일을 저장한 상황: 교체 직전 대조가 이 변경을 잡아야 한다.
    const racing = HARNESS.replace(
      "try:\n    result = module.execute",
      "real_write = module.write_atomic\n" +
        "real_fsync = module.os.fsync\n" +
        "def racing_write(path, content, mode, read_as=None):\n" +
        "    if read_as is None:\n" +
        "        return real_write(path, content, mode)\n" +
        "    def fsync_then_save(fd):\n" +
        "        real_fsync(fd)\n" +
        "        module.os.fsync = real_fsync\n" +
        "        pathlib.Path(pathlib.Path.home(), '.claude', 'settings.json').write_text('{\"theme\": \"dark\", \"model\": \"agent saved this\"}\\n')\n" +
        "    module.os.fsync = fsync_then_save\n" +
        "    return real_write(path, content, mode, read_as)\n" +
        "module.write_atomic = racing_write\n" +
        "try:\n    result = module.execute",
    );
    const result = spawnSync(PYTHON, ["-c", racing, HELPER, '["set","theme","light"]', path, "execute", "y"], {
      encoding: "utf8", timeout: 5_000, env: { ...process.env, HOME: home },
    });
    if (result.error) throw result.error;
    expectSuccess({ status: result.status, stdout: result.stdout, stderr: result.stderr });
    expect(result.stdout).toContain("Claude Code: failed (settings changed while mast was updating them); nothing changed");
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "dark", model: "agent saved this" });
    expect(readdirSync(join(home, ".claude"))).toEqual(["settings.json"]);
    expect(readSettings(path)).toEqual({ theme: "light" });
  });

  it("treats a null agent key as missing: Claude Code gets the target, Antigravity keeps its default", () => {
    const home = tempHome();
    seedAgents(home, { theme: null, model: "kept" }, { colorScheme: null });
    const result = invoke(["set", "theme", "light"], fixture(), { home, answer: "y" });
    expectSuccess(result);
    expect(result.stdout).toContain('Claude Code: changed theme unset -> "light"');
    expect(result.stdout).toContain('Antigravity CLI: left colorScheme "terminal" unchanged');
    expect(readSettings(claudeSettings(home))).toEqual({ theme: "light", model: "kept" });
    expect(readSettings(antigravitySettings(home))).toEqual({ colorScheme: null });
  });

  it("reports a deeply nested agent file as failed and still saves mast's theme", () => {
    const home = tempHome();
    const nested = "[".repeat(100_000) + "]".repeat(100_000);
    seedAgents(home, nested);
    const path = fixture();
    const result = invoke(["set", "theme", "light"], path, { home, answer: "y" });
    expectSuccess(result);
    expect(result.stdout).toContain("Claude Code: failed");
    expect(readFileSync(claudeSettings(home), "utf8")).toBe(nested);
    expect(readSettings(path)).toEqual({ theme: "light" });
  });

  it("keeps key order and the file mode when it rewrites an agent file", () => {
    const home = tempHome();
    seedAgents(home, '{"b": 1, "theme": "dark", "a": 2}\n');
    chmodSync(claudeSettings(home), 0o640);
    expectSuccess(invoke(["set", "theme", "light"], fixture(), { home, answer: "y" }));
    expect(readFileSync(claudeSettings(home), "utf8")).toBe('{\n  "b": 1,\n  "theme": "light",\n  "a": 2\n}\n');
    expect(statSync(claudeSettings(home)).mode & 0o777).toBe(0o640);
  });

  it("writes through a symbolic link and keeps the link itself", () => {
    const home = tempHome();
    const real = join(ROOT, "real-claude-settings.json");
    writeFileSync(real, '{"theme": "dark"}\n');
    mkdirSync(join(home, ".claude"), { recursive: true });
    symlinkSync(real, claudeSettings(home));
    expectSuccess(invoke(["set", "theme", "light"], fixture(), { home, answer: "y" }));
    expect(lstatSync(claudeSettings(home)).isSymbolicLink()).toBe(true);
    expect(readlinkSync(claudeSettings(home))).toBe(real);
    expect(JSON.parse(readFileSync(real, "utf8"))).toEqual({ theme: "light" });
  });

  it("leaves a missing, broken, or non-object agent file alone and still saves mast's theme", () => {
    const home = tempHome();
    seedAgents(home, "not json", "[1, 2]");
    const path = fixture();
    const result = invoke(["set", "theme", "light"], path, { home, answer: "y" });
    expectSuccess(result);
    expect(readFileSync(claudeSettings(home), "utf8")).toBe("not json");
    expect(readFileSync(antigravitySettings(home), "utf8")).toBe("[1, 2]");
    expect(result.stdout).toContain("Claude Code: failed");
    expect(result.stdout).toContain("Antigravity CLI: failed");
    expect(readSettings(path)).toEqual({ theme: "light" });
    expect(existsSync(join(home, ".codex"))).toBe(false);
  });

  it("never creates a missing agent directory or file", () => {
    const home = tempHome();
    const result = invoke(["set", "theme", "light"], fixture(), { home, answer: "y" });
    expectSuccess(result);
    expect(result.stdout).toContain("Claude Code: settings file not found");
    expect(readdirSync(home)).toEqual([]);
  });
});
