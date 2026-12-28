// @vitest-environment node

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { releaseScript } from "./setup-script";

import { describe, expect, it } from "vitest";

const onLinux = process.platform === "linux";
const linuxSuite = onLinux ? describe : describe.skip;

function filesUnder(dir: string): string[] {
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => relative(dir, join(entry.parentPath, entry.name)))
    .sort();
}

const PER_TAB = (id: number) => [
  `history/tab-${id}`,
  `history/zsh-tab-${id}`,
  `prompt/tab-${id}`,
  `resume/tab-${id}`,
  `resume/tab-${id}.tmp.4242`,
  `agent-hooks/tab-${id}.json`,
  `agent-hooks/tab-${id}.lock`,
  `agent-hooks/tab-${id}.diag`,
  `agent-hooks/tab-${id}.json.tmp.123`,
  `agent-hooks/tab-${id}.diag.tmp.456`,
];

linuxSuite("closed-tab release script", () => {
  it("개별 복구용 힌트만 제한된 크기로 읽고 링크는 따라가지 않는다", () => {
    const home = mkdtempSync(join(tmpdir(), "mast reopen-"));
    try {
      const mast = join(home, ".mast");
      const file = join(mast, "resume/tab-7");
      mkdirSync(dirname(file), { recursive: true });
      const script = releaseScript([7], true);
      const run = () => spawnSync("bash", ["--noprofile", "--norc", "-c", script], {
        env: { HOME: home, PATH: process.env.PATH }, encoding: "utf8", timeout: 5000,
      });
      writeFileSync(file, "codex resume 7\n120\n2");
      expect(run().stdout).toBe("codex resume 7\n120\n2");
      expect(filesUnder(mast)).toEqual([]);
      writeFileSync(file, "a".repeat(4096));
      expect(run().stdout).toHaveLength(301);
      writeFileSync(file + "1", "codex resume private");
      symlinkSync(file + "1", file);
      expect(run().stdout).toBe("");
      expect(run().status).toBe(0);
      expect(filesUnder(mast)).toEqual(["resume/tab-71"]);
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("removes every per-tab file of the closed tabs and leaves their numeric neighbours", () => {
    const root = mkdtempSync(join(tmpdir(), "mast release-"));
    try {
      const home = join(root, "home with spaces");
      const mast = join(home, ".mast");
      for (const file of [...PER_TAB(7), ...PER_TAB(12), ...PER_TAB(71), ...PER_TAB(1)]) {
        mkdirSync(dirname(join(mast, file)), { recursive: true });
        writeFileSync(join(mast, file), "x");
      }

      const script = releaseScript([7, 12]);
      const run = spawnSync("bash", ["--noprofile", "--norc", "-c", script], {
        env: { HOME: home, PATH: process.env.PATH },
        encoding: "utf8",
        timeout: 10_000,
      });

      expect(run.stderr).toBe("");
      expect(run.stdout).toBe("");
      expect(run.status).toBe(0);
      expect(filesUnder(mast)).toEqual([...PER_TAB(71), ...PER_TAB(1)].sort());
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
