import { dirname, join } from "node:path";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export function loadAppStyles(): void {
  const style = document.createElement("style");
  const root = join(dirname(fileURLToPath(import.meta.url)), "../src");
  style.textContent = ["app/styles.css", "features/changes/changes.css"]
    .map((file) => readFileSync(join(root, file), "utf8")).join("\n");
  document.head.append(style);
}
