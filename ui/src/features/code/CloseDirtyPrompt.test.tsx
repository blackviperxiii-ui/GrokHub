import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const win = vi.hoisted(() => ({
  onCloseRequested: vi.fn(),
  close: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => win }));

vi.mock("../../transport", () => ({
  inShell: () => true,
  currentWindow: () => Promise.resolve(win),
}));

import { CloseDirtyPrompt } from "./CloseDirtyPrompt";
import {
  EDITOR_CLOSE_ASK,
  EDITOR_CLOSE_CANCEL,
  EDITOR_CLOSE_DISCARD,
  EDITOR_CLOSE_SAVE,
  isEditorDirty,
  registerEditorCloseHandlers,
  resetEditorDirtyForTests,
  setDirtySource,
  setEditorDirty,
} from "./editorDirty";

describe("CloseDirtyPrompt", () => {
  let closeHandler: ((event: { preventDefault: () => void }) => void | Promise<void>) | null;
  const unlisten = vi.fn();
  const save = vi.fn(async () => {
    setEditorDirty(false, null);
  });
  const discard = vi.fn(() => {
    setEditorDirty(false, null);
  });

  beforeEach(() => {
    resetEditorDirtyForTests();
    localStorage.clear();
    closeHandler = null;
    unlisten.mockReset();
    save.mockClear();
    discard.mockClear();
    win.close.mockReset().mockResolvedValue(undefined);
    win.onCloseRequested.mockReset().mockImplementation(async (handler) => {
      closeHandler = handler;
      return unlisten;
    });
    registerEditorCloseHandlers({ save, discard });
  });

  afterEach(() => {
    resetEditorDirtyForTests();
    registerEditorCloseHandlers(null);
  });

  it("shows Save / Discard / Cancel when a dirty editor closes", async () => {
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(win.onCloseRequested).toHaveBeenCalled());
    expect(closeHandler).not.toBeNull();

    const preventDefault = vi.fn();
    await act(async () => {
      await closeHandler?.({ preventDefault });
    });
    expect(preventDefault).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: EDITOR_CLOSE_DISCARD })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: EDITOR_CLOSE_CANCEL })).toBeInTheDocument();
    expect(win.close).not.toHaveBeenCalled();
  });

  it("lets a clean close pass through with no prompt", async () => {
    setEditorDirty(false, null);
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(win.onCloseRequested).toHaveBeenCalled());

    const preventDefault = vi.fn();
    await act(async () => {
      await closeHandler?.({ preventDefault });
    });
    expect(preventDefault).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeNull();
    expect(win.close).toHaveBeenCalledTimes(1);
    expect(unlisten).toHaveBeenCalled();
  });

  it("Cancel keeps the window open", async () => {
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_CANCEL }));
    expect(screen.queryByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeNull();
    expect(win.close).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
    expect(discard).not.toHaveBeenCalled();
  });

  it("Discard clears dirty and closes", async () => {
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_DISCARD }));
    expect(discard).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
  });

  it("Save runs the editor save then closes when clean", async () => {
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
    await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
  });

  it("prompts, saves, and discards for a registered non-code source like Personal", async () => {
    const memorySave = vi.fn(async () => {
      setDirtySource("memory", null);
    });
    const memoryDiscard = vi.fn(() => {
      setDirtySource("memory", null);
    });
    setDirtySource("memory", "Personal notes", { save: memorySave, discard: memoryDiscard });

    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    expect(screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeInTheDocument();
    expect(screen.getByText(/Personal notes has edits that aren't saved\./)).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
    await waitFor(() => expect(memorySave).toHaveBeenCalledTimes(1));
    expect(save).not.toHaveBeenCalled();
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));

    win.close.mockClear();
    act(() => {
      setDirtySource("memory", "Personal notes", { save: memorySave, discard: memoryDiscard });
    });
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_DISCARD }));
    expect(memoryDiscard).toHaveBeenCalledTimes(1);
    expect(discard).not.toHaveBeenCalled();
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
  });

  it("only saves currently dirty sources when another registered source is clean", async () => {
    const memSave = vi.fn(async () => {
      setDirtySource("memory", null);
    });
    const memDiscard = vi.fn();
    setDirtySource("memory", "SOUL.md", { save: memSave, discard: memDiscard });
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    expect(screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toHaveTextContent(
      "SOUL.md has edits that aren't saved.",
    );
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
    await waitFor(() => expect(memSave).toHaveBeenCalledTimes(1));
    expect(save).not.toHaveBeenCalled();
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
  });

  it("offers no Save when the edits' page is gone, and Discard still clears them and closes", async () => {
    registerEditorCloseHandlers(null);
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    expect(screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toHaveTextContent(
      "README.md has edits that can't be saved from here.",
    );
    expect(screen.queryByRole("button", { name: EDITOR_CLOSE_SAVE })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_DISCARD }));
    expect(isEditorDirty()).toBe(false);
    await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
  });

  it("shows an error inside the prompt when Save rejects instead of failing silently", async () => {
    save.mockRejectedValueOnce(new Error("disk full"));
    setEditorDirty(true, "README.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    expect(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE })).toBeEnabled();
    expect(win.close).not.toHaveBeenCalled();
  });

  it("does not reopen the prompt unexpectedly when another source becomes dirty after cleaning", async () => {
    setEditorDirty(true, "A.md");
    render(<CloseDirtyPrompt />);
    await waitFor(() => expect(closeHandler).not.toBeNull());
    await act(async () => {
      await closeHandler?.({ preventDefault: vi.fn() });
    });
    expect(screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeInTheDocument();
    act(() => setEditorDirty(false, null));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    act(() => setEditorDirty(true, "B.md"));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });
});
