import { afterEach, describe, expect, it } from "vitest";
import {
  clearEditorDraft,
  closeDecision,
  EDITOR_DRAFT_KEY,
  editorCloseHandlers,
  isEditorDirty,
  editorDirtyPath,
  readEditorDraft,
  registerEditorCloseHandlers,
  releaseEditorSource,
  resetEditorDirtyForTests,
  setDirtySource,
  setEditorDirty,
  subscribeEditorDirty,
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

  it("tracks multiple keyed dirty sources independently and discards only dirty ones", async () => {
    let codeSaved = 0;
    let codeDiscarded = 0;
    let memSaved = 0;
    let memDiscarded = 0;
    setDirtySource("code", null, {
      save: async () => {
        codeSaved += 1;
      },
      discard: () => {
        codeDiscarded += 1;
      },
    });
    setDirtySource("memory", "SOUL.md", {
      save: async () => {
        memSaved += 1;
        setDirtySource("memory", null);
      },
      discard: () => {
        memDiscarded += 1;
      },
    });
    expect(isEditorDirty()).toBe(true);
    expect(editorDirtyPath()).toBe("SOUL.md");

    setDirtySource("code", "README.md");
    expect(editorDirtyPath()).toBe("SOUL.md, README.md");

    setDirtySource("code", null);
    expect(isEditorDirty()).toBe(true);
    expect(editorDirtyPath()).toBe("SOUL.md");

    await editorCloseHandlers()?.save();
    expect(memSaved).toBe(1);
    expect(codeSaved).toBe(0);
    expect(isEditorDirty()).toBe(false);

    setDirtySource("memory", "Global notes");
    editorCloseHandlers()?.discard();
    expect(memDiscarded).toBe(1);
    expect(codeDiscarded).toBe(0);
    expect(isEditorDirty()).toBe(false);
    expect(editorDirtyPath()).toBeNull();
  });

  it("releasing a gone editor leaves a newer editor's handlers and mark alone", () => {
    const old = { save: async () => {}, discard: () => {} };
    const fresh = { save: async () => {}, discard: () => {} };
    registerEditorCloseHandlers(old);
    registerEditorCloseHandlers(fresh);
    setEditorDirty(true, "README.md");

    releaseEditorSource(old);
    expect(editorDirtyPath()).toBe("README.md");
    expect(editorCloseHandlers()).not.toBeNull();

    releaseEditorSource(fresh);
    expect(isEditorDirty()).toBe(false);
    expect(editorCloseHandlers()).toBeNull();
  });

  it("notifies subscribers when close handlers change with the same label", () => {
    let calls = 0;
    const stop = subscribeEditorDirty(() => {
      calls += 1;
    });
    const handlers = { save: async () => {}, discard: () => {} };
    setDirtySource("memory", "SOUL.md", handlers);
    expect(calls).toBe(1);
    setDirtySource("memory", "SOUL.md", null);
    expect(calls).toBe(2);
    stop();
  });
});
