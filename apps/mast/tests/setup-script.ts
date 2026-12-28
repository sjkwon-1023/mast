import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

// 앱의 조립 함수를 그대로 실행한다. Tauri와 Windows SDK 없이도 Linux에서 검증할 수 있다.
function buildScript(args: string[]) {
  const dir = mkdtempSync(join(tmpdir(), "mast-setup-"));
  try {
    const source = join(dirname(fileURLToPath(import.meta.url)), "wsl-scripts.rs");
    const binary = join(dir, process.platform === "win32" ? "setup.exe" : "setup");
    execFileSync("rustc", ["--edition=2021", source, "-o", binary]);
    return execFileSync(binary, args, { encoding: "utf8" });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export function releaseScript(tabs: number[], captureHint = false): string {
  return buildScript([captureHint ? "release-with-hint" : "release", ...tabs.map(String)]);
}

let setup: { version: number; script: string } | undefined;

export function getSetup() {
  if (!setup) {
    const output = buildScript(["setup"]);
    const end = output.indexOf("\n");
    setup = { version: Number(output.slice(0, end)), script: output.slice(end + 1) };
  }
  return setup;
}

export function installCli(home: string): string {
  execFileSync("bash", ["--noprofile", "--norc", "-s"], {
    input: getSetup().script,
    cwd: home,
    env: { HOME: home, PATH: "/usr/local/bin:/usr/bin:/bin" },
    timeout: 30_000,
  });
  return join(home, ".mast", "bin", "mast");
}

export function installedScript(name: string): string {
  const home = mkdtempSync(join(tmpdir(), "mast-home-"));
  try {
    installCli(home);
    return readFileSync(join(home, ".mast", "bin", name), "utf8");
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}
