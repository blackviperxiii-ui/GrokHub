import { afterEach, describe, expect, it } from "vitest";
import {
  clearEditorDraft,
  closeDecision,
  EDITOR_DRAFT_KEY,
  isEditorDirty,
  editorDirtyPath,
  readEditorDraft,
  resetEditorDirtyForTests,
  setEditorDirty,
  writeEditorDraft,
} from "./editorDirty";

describe("editorDirty", () => {
  afterEach(() => {
    resetEditorDirtyForTests();
    localStorage.clear();
  });

  it("closeDecision asks only when dirty with a path", () => {
    expect(closeDecision(true, "README.md")).toEqual({ kind: "ask", path: "README.md" });
    expect(closeDecision(false, "README.md")).toEqual({ kind: "allow" });
    expect(closeDecision(true, null)).toEqual({ kind: "allow" });
    expect(closeDecision(false, null)).toEqual({ kind: "allow" });
  });

  it("setEditorDirty tracks the shared flag and path", () => {
    expect(isEditorDirty()).toBe(false);
    expect(editorDirtyPath()).toBeNull();
    setEditorDirty(true, "src/main.rs");
    expect(isEditorDirty()).toBe(true);
    expect(editorDirtyPath()).toBe("src/main.rs");
    setEditorDirty(false, "src/main.rs");
    expect(isEditorDirty()).toBe(false);
    expect(editorDirtyPath()).toBeNull();
  });

  it("writes and reads a localStorage draft, and clear removes it", () => {
    writeEditorDraft({
      path: "README.md",
      text: "Draft body\n",
      saved: "# Demo\n",
      root: "/home/user/demo",
    });
    expect(localStorage.getItem(EDITOR_DRAFT_KEY)).toContain("Draft body");
    expect(readEditorDraft()).toEqual({
      path: "README.md",
      text: "Draft body\n",
      saved: "# Demo\n",
      root: "/home/user/demo",
    });
    clearEditorDraft();
    expect(readEditorDraft()).toBeNull();
    expect(localStorage.getItem(EDITOR_DRAFT_KEY)).toBeNull();
  });
});
