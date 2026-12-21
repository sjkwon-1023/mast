import { dirname, join } from "node:path";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export function loadAppStyles(): void {
  const style = document.createElement("style");
  style.textContent = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../src/app/styles.css"), "utf8");
  document.head.append(style);
}
