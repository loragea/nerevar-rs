import assert from "node:assert/strict";
import { test } from "node:test";
import { asksForUndo, changeInWords, undoneInWords } from "./undo.ts";

const press = {
  key: "z",
  ctrlKey: true,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  repeat: false,
  defaultPrevented: false,
  target: { tagName: "BUTTON" },
};

test("Ctrl+Z takes a change back, and in a text field only what was typed", () => {
  assert.equal(asksForUndo(press), true);
  assert.equal(asksForUndo({ ...press, key: "Z" }), true);
  assert.equal(
    asksForUndo({ ...press, ctrlKey: false, metaKey: true }),
    true,
    "on a Mac",
  );
  assert.equal(asksForUndo({ ...press, ctrlKey: false }), false);
  assert.equal(asksForUndo({ ...press, shiftKey: true }), false);
  assert.equal(asksForUndo({ ...press, defaultPrevented: true }), false);
  assert.equal(asksForUndo({ ...press, repeat: true }), false, "held down");
  for (const tagName of ["INPUT", "TEXTAREA"]) {
    assert.equal(asksForUndo({ ...press, target: { tagName } }), false);
  }
});

test("a change is named by what was done", () => {
  assert.equal(
    changeInWords({
      kind: "edit",
      edit: {
        kind: "setPackageEnabled",
        package: "Better Bodies",
        enabled: false,
      },
    }),
    "Better Bodies turned off",
  );
  assert.equal(
    changeInWords({ kind: "removal", package: "Better Bodies" }),
    "Better Bodies removed",
  );
});

test("the co-admin is told what an undo has left alone", () => {
  const apply = { kind: "apply" as const, at: "", gone: [] };
  assert.equal(
    undoneInWords(apply, [], true),
    "The way back is ready. The players get it when you apply it.",
  );
  assert.equal(
    undoneInWords(apply, ["Better Bodies"], false),
    "Better Bodies stays as it is, since somebody else may have changed it since.",
  );
  assert.match(
    undoneInWords(apply, ["A", "B"], true) ?? "",
    /ready.*A, B stay/,
  );
  assert.equal(
    undoneInWords({ kind: "removal", package: "A" }, [], true),
    null,
  );
});
