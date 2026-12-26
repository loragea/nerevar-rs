import type { LoadOrderEdit, UndoableChange } from "@/types";

/** What a change was, as in "Last change: …". */
export function changeInWords(change: UndoableChange): string {
  switch (change.kind) {
    case "edit":
      return editInWords(change.edit);
    case "removal":
      return `${change.package} removed`;
    case "upload":
      return `${change.package} uploaded`;
    case "apply":
      return `applied for all players, ${new Date(change.at).toLocaleString()}`;
  }
}

function editInWords(edit: LoadOrderEdit): string {
  const turned = (enabled: boolean) => (enabled ? "turned on" : "turned off");
  switch (edit.kind) {
    case "setPackageEnabled":
      return `${edit.package} ${turned(edit.enabled)}`;
    case "setPluginEnabled":
      return `${edit.plugin} ${turned(edit.enabled)}`;
    case "movePackage":
      return `${edit.package} moved`;
    case "movePlugin":
      return `${edit.plugin} moved`;
    case "sortPluginsOnHost":
      return "the order of the plugins left to the host";
  }
}

/**
 * What came of taking `change` back, where the page does not show that by itself. `stay` are
 * the packages that are left as they are, and `waits` says whether there is anything to apply.
 */
export function undoneInWords(
  change: UndoableChange,
  stay: string[],
  waits: boolean,
): string | null {
  const sentences: string[] = [];
  if (change.kind === "apply" && waits) {
    sentences.push(
      "The way back is ready. The players get it when you apply it.",
    );
  }
  if (stay.length > 0) {
    const are = stay.length > 1 ? "stay as they are" : "stays as it is";
    sentences.push(
      `${stay.join(", ")} ${are}, since somebody else may have changed ${stay.length > 1 ? "them" : "it"} since.`,
    );
  }
  return sentences.length > 0 ? sentences.join(" ") : null;
}

type KeyPress = Pick<
  KeyboardEvent,
  | "key"
  | "ctrlKey"
  | "metaKey"
  | "shiftKey"
  | "altKey"
  | "repeat"
  | "defaultPrevented"
> & { target: unknown };

/** Whether it is Ctrl+Z, or Cmd+Z, for the page and not for a text that is being written. */
export function asksForUndo(press: KeyPress): boolean {
  const { tagName = "", isContentEditable = false } = (press.target ??
    {}) as Partial<HTMLElement>;
  const writing =
    isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(tagName);
  return (
    press.key.toLowerCase() === "z" &&
    press.ctrlKey !== press.metaKey &&
    !press.shiftKey &&
    !press.altKey &&
    !press.repeat &&
    !press.defaultPrevented &&
    !writing
  );
}
