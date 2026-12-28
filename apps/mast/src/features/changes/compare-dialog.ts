import { gitTargets } from "../../infrastructure/backend";
import { abbreviatePath } from "../workspace/sidebar-model";

export interface ReviewTarget {
  path: string;
  base: string | null;
}

export function shortRef(ref: string): string {
  return ref.replace(/^refs\/(heads|remotes|tags)\//, "");
}

function option(parent: HTMLElement, label: string, value: string): void {
  const item = document.createElement("option");
  item.value = value;
  item.textContent = label;
  parent.append(item);
}

export function openCompareDialog(
  root: HTMLElement,
  distro: string | null,
  current: ReviewTarget,
  original: string,
  workspace: string | null,
  apply: (target: ReviewTarget) => void,
): void {
  const dialog = document.createElement("dialog");
  dialog.className = "changes-picker";
  dialog.dataset.blockNavigation = "";
  dialog.setAttribute("aria-labelledby", "changes-picker-title");
  dialog.innerHTML = `<form>
    <h2 id="changes-picker-title">Compare changes</h2>
    <label>Worktree<select name="worktree"></select></label>
    <label>Compare against<select name="base"></select></label>
    <p class="changes-explanation"></p>
    <p role="status"></p>
    <footer><button type="button">Cancel</button><button type="submit">Apply</button></footer>
  </form>`;
  const tree = dialog.querySelector<HTMLSelectElement>("[name=worktree]")!;
  const base = dialog.querySelector<HTMLSelectElement>("[name=base]")!;
  const note = dialog.querySelector<HTMLElement>(".changes-explanation")!;
  const status = dialog.querySelector<HTMLElement>("[role=status]")!;
  const submit = dialog.querySelector<HTMLButtonElement>("[type=submit]")!;
  const paths = new Map<string, string>();
  paths.set(current.path, current.path);
  if (original !== current.path) paths.set(original, `Opened from · ${original}`);
  if (workspace && workspace !== current.path) paths.set(workspace, `Workspace · ${workspace}`);

  function showPaths(selected: string): void {
    tree.replaceChildren();
    for (const [path, name] of paths) option(tree, name, path);
    tree.value = selected;
    tree.title = selected;
  }

  function explain(): void {
    note.textContent = base.value
      ? "Commits from the common ancestor to this worktree’s HEAD. Uncommitted changes are excluded."
      : "Changes in this worktree, including staged and untracked files.";
  }

  let available = new Set<string>();
  async function load(path: string, ref: string | null): Promise<void> {
    tree.disabled = base.disabled = submit.disabled = true;
    status.textContent = "Loading worktrees and branches…";
    base.replaceChildren();
    option(base, "Uncommitted changes", "");
    explain();
    try {
      const targets = await gitTargets(distro, path);
      if (!dialog.open) return;
      available = new Set([path]);
      for (const item of targets.worktrees) {
        available.add(item.path);
        const name = item.branch ? shortRef(item.branch) : "Detached HEAD";
        paths.set(item.path, `${name}  ·  ${abbreviatePath(item.path)}`);
      }
      showPaths(path);
      const groups = new Map<string, HTMLOptGroupElement>();
      for (const name of targets.refs) {
        const label = name.startsWith("refs/tags/") ? "Tags" : name.startsWith("refs/remotes/") ? "Remote branches" : "Local branches";
        let group = groups.get(label);
        if (!group) {
          group = document.createElement("optgroup");
          group.label = label;
          groups.set(label, group);
          base.append(group);
        }
        option(group, shortRef(name), name);
      }
      status.textContent = targets.truncated ? "The branch and tag list was truncated." : "";
      if (ref && targets.refs.includes(ref)) base.value = ref;
      else if (ref) status.textContent = "The previous base is unavailable. Choose a new base.";
    } catch (err) {
      if (dialog.open) status.textContent = `Cannot list worktrees and branches. ${err}`;
    } finally {
      tree.disabled = submit.disabled = false;
      base.disabled = base.options.length < 2;
      explain();
    }
  }

  tree.addEventListener("change", () => {
    tree.title = tree.value;
    if (!available.has(tree.value)) void load(tree.value, null);
  });
  base.addEventListener("change", explain);
  dialog.querySelector("form")!.addEventListener("submit", (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    const target = { path: tree.value, base: base.value || null };
    dialog.close();
    apply(target);
  });
  dialog.querySelector("button")!.addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => dialog.remove());
  showPaths(current.path);
  root.append(dialog);
  dialog.showModal();
  void load(current.path, current.base);
}
