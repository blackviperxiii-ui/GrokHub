import { act, render } from "@testing-library/react";
import { Activity } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { dirtySources, editorCloseHandlers, isEditorDirty, resetEditorDirtyForTests, subscribeEditorDirty } from "./editorDirty";
import { hasUnsavedText, useDirtySource } from "./useDirtySource";

function Editor({ text, save = async () => {} }: { text: string; save?: () => Promise<void> }) {
  useDirtySource("notes", hasUnsavedText(text) ? "Notes" : null, { save, discard: () => {} });
  return null;
}

describe("useDirtySource", () => {
  afterEach(() => resetEditorDirtyForTests());

  it("counts only text that is neither blank nor what the editor opened with", () => {
    expect(hasUnsavedText("")).toBe(false);
    expect(hasUnsavedText(" \n ", "old")).toBe(false);
    expect(hasUnsavedText("old\n", "old")).toBe(false);
    expect(hasUnsavedText("new", "old")).toBe(true);
  });

  it("keeps the mark while its page is hidden, and drops it on a real unmount", async () => {
    const heard = vi.fn();
    subscribeEditorDirty(heard);
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <Editor text="words" />
      </Activity>
    );
    const { rerender, unmount } = render(page("visible"));
    expect(isEditorDirty()).toBe(true);
    rerender(page("hidden"));
    await act(async () => {});
    expect(dirtySources()[0]).toMatchObject({ id: "notes", label: "Notes" });
    expect(dirtySources()[0].handlers).not.toBeNull();
    // Gone while hidden, when only insertion effects still clean up.
    heard.mockClear();
    unmount();
    await act(async () => {});
    expect(isEditorDirty()).toBe(false);
    expect(heard).toHaveBeenCalledTimes(1);
  });

  it("saves what the page holds now, and stays marked when that fails", async () => {
    const first = vi.fn(async () => {});
    const second = vi.fn<() => Promise<void>>().mockRejectedValue(new Error("disk full"));
    const { rerender } = render(<Editor text="a" save={first} />);
    rerender(<Editor text="ab" save={second} />);
    await expect(editorCloseHandlers()!.save()).rejects.toThrow("disk full");
    expect(first).not.toHaveBeenCalled();
    expect(isEditorDirty()).toBe(true);
    second.mockResolvedValueOnce(undefined);
    await editorCloseHandlers()!.save();
    expect(isEditorDirty()).toBe(false);
  });

  it("leaves a replacement's mark alone when the old editor unmounts", async () => {
    const { rerender } = render(<Editor key="1" text="one" />);
    rerender(<Editor key="2" text="two" />);
    await act(async () => {});
    expect(isEditorDirty()).toBe(true);
  });
});
