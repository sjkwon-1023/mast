import { copyText } from "../wsl/clipboard";
import type { TerminalView } from "./view";
import "./resume-hint.css";

export function showResumeHint(view: Pick<TerminalView, "root" | "focus">, command: string): void {
  const box = document.createElement("div");
  box.className = "resume-hint";
  box.setAttribute("role", "group");
  box.setAttribute("aria-label", "Resume previous conversation");

  const text = document.createElement("div");
  const title = document.createElement("strong");
  title.textContent = "Resume previous conversation";
  const code = document.createElement("code");
  code.textContent = code.title = command;
  text.append(title, code);

  const copy = document.createElement("button");
  copy.type = "button";
  copy.textContent = "Copy command";
  const dismiss = document.createElement("button");
  dismiss.type = "button";
  dismiss.className = "resume-dismiss";
  dismiss.textContent = "×";
  dismiss.title = "Dismiss";
  dismiss.setAttribute("aria-label", dismiss.title);

  function close(): void {
    const focused = box.contains(document.activeElement);
    box.remove();
    if (focused) view.focus();
  }
  dismiss.onclick = close;
  box.onkeydown = (event) => {
    if (event.key === "Escape") close();
  };
  copy.onclick = async () => {
    if (await copyText(command)) close();
    else {
      title.textContent = "Copy failed. Select the command to copy it.";
      const selection = window.getSelection();
      selection?.selectAllChildren(code);
    }
  };
  const actions = document.createElement("div");
  actions.className = "resume-actions";
  actions.append(copy, dismiss);
  box.append(text, actions);
  view.root.append(box);
}
