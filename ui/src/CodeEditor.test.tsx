import "@testing-library/jest-dom/vitest";
import { Activity } from "react";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Language, LanguageSupport } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import type { CodeFileEntry, CodeFileListing, CodeFileText, CodeFileWalk } from "./api";

const api = vi.hoisted(() => ({
  codeFilesList: vi.fn<(path: string, offset?: number) => Promise<CodeFileListing>>(),
  codeFilesWalk: vi.fn<() => Promise<CodeFileWalk>>(),
  codeFileRead: vi.fn<(path: string) => Promise<CodeFileText>>(),
  codeFileWrite: vi.fn<(path: string, text: string, root: string) => Promise<CodeFileText>>(),
}));

const clipboard = vi.hoisted(() => ({ copyText: vi.fn<(text: string) => Promise<boolean>>(() => Promise.resolve(true)) }));

vi.mock("./api", () => api);
vi.mock("./features/clipboard/copyText", () => clipboard);

import CodeEditor, {
  EDITOR_DISCARD,
  CHANGED_ON_DISK,
  DRAFT_DELAY_MS,
  EDITOR_CHANGED,
  EDITOR_DRAFT_RESTORED,
  EDITOR_DRAFT_STALE,
  EDITOR_EMPTY,
  FILE_PAGE_SIZE,
  languageFor,
  parentOf,
  usesCrlf,
} from "./CodeEditor";
import {
  clearEditorDraft,
  editorCloseHandlers,
  isEditorDirty,
  readEditorDraft,
  resetEditorDirtyForTests,
  writeEditorDraft,
} from "./features/code/editorDirty";

/** Observable language name from `languageFor`, or `""` for plain text. */
async function languageName(path: string): Promise<string> {
  const exts = await languageFor(path);
  if (exts.length === 0) return "";
  const first = exts[0];
  if (first instanceof LanguageSupport) return first.language.name;
  if (first instanceof Language) return first.name;
  throw new Error(`languageFor(${JSON.stringify(path)}) returned no named language`);
}

const ROOT: CodeFileListing = {
  path: "",
  entries: [
    { name: "src", path: "src", dir: true },
    { name: "README.md", path: "README.md", dir: false },
  ],
  more: false,
};
const SRC: CodeFileListing = {
  path: "src",
  entries: [{ name: "main.rs", path: "src/main.rs", dir: false }],
  more: false,
};

// Every UI source except tests, as text.
const sources = import.meta.glob<string>(["./*.ts", "./*.tsx", "!./*.test.*"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** The live CodeMirror view, found through its public DOM lookup. */
function editorView(): EditorView {
  const view = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
  if (!view) throw new Error("no editor on screen");
  return view;
}

function editorText(): string {
  return document.querySelector(".cm-content")?.textContent ?? "";
}

/** The project folder the stand-in desktop reads from. */
const DEMO = "/home/user/demo";

/** A folder with a few files, for the tests that pick one after another. */
const WIDE: CodeFileListing = {
  path: "",
  entries: ["README.md", "b.rs", "slow.txt"].map((name) => ({ name, path: name, dir: false })),
  more: false,
};

/** The backend's project walk, as the folder listings this test mocks would give it. */
async function walkListings(dir = ""): Promise<CodeFileWalk> {
  const list = api.codeFilesList.getMockImplementation();
  const listing = list ? await list(dir) : { path: dir, entries: [], more: false };
  const files: CodeFileEntry[] = [];
  for (const entry of listing.entries) {
    if (entry.dir) files.push(...(await walkListings(entry.path)).files);
    else files.push(entry);
  }
  return { files, truncated: false };
}

/** An answer the test gives by hand, to land it late. */
function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  let reject: (why: unknown) => void = () => {};
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));

/** Ctrl+S in the editor, as the keyboard sends it. */
function pressSave() {
  act(() => {
    editorView().contentDOM.dispatchEvent(
      new KeyboardEvent("keydown", { key: "s", code: "KeyS", ctrlKey: true, bubbles: true, cancelable: true }),
    );
  });
}

/** Ctrl+F in the editor, as the keyboard sends it. */
function pressFind() {
  act(() => {
    editorView().contentDOM.dispatchEvent(
      new KeyboardEvent("keydown", { key: "f", code: "KeyF", ctrlKey: true, bubbles: true, cancelable: true }),
    );
  });
}

describe("Code tab → Editor", () => {
  beforeEach(() => {
    resetEditorDirtyForTests();
    clearEditorDraft();
    api.codeFilesList.mockReset();
    api.codeFileRead.mockReset();
    api.codeFileWrite.mockReset();
    api.codeFilesWalk.mockReset();
    api.codeFilesWalk.mockImplementation(() => walkListings());
    api.codeFilesList.mockImplementation((p) => Promise.resolve(p === "src" ? SRC : ROOT));
    api.codeFileRead.mockImplementation((p) =>
      Promise.resolve({ path: p, text: p === "README.md" ? "# Demo\n" : "fn main() {}\n", root: DEMO }),
    );
    api.codeFileWrite.mockImplementation((p, text, root) => Promise.resolve({ path: p, text, root }));
  });

  it("lists the project root, walks into a folder and back up via the breadcrumb", async () => {
    render(<CodeEditor />);
    const tree = await screen.findByRole("listbox", { name: "Project files" });
    expect(within(tree).getAllByRole("option").map((el) => el.textContent)).toEqual(["src/", "README.md"]);
    expect(screen.queryByRole("tab", { name: "README.md" })).toBeNull();
    expect(screen.getByText(EDITOR_EMPTY)).toBeInTheDocument();
    expect(api.codeFilesList).toHaveBeenCalledWith("");
    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    expect(await screen.findByRole("option", { name: "main.rs" })).toBeInTheDocument();
    expect(api.codeFilesList).toHaveBeenLastCalledWith("src");
    await userEvent.click(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "Project" }));
    expect(await screen.findByRole("option", { name: "README.md" })).toBeInTheDocument();
  });

  it("filters the folder list by name with a literal match", async () => {
    render(<CodeEditor />);
    await screen.findByRole("option", { name: "README.md" });
    await userEvent.type(screen.getByRole("searchbox", { name: "Filter files in this folder" }), "README");
    expect(screen.getByRole("option", { name: "README.md" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "src/" })).toBeNull();
  });

  it("opens a file from Ctrl+P quick-open with a literal path", async () => {
    render(<CodeEditor />);
    await screen.findByRole("option", { name: "README.md" });
    await userEvent.keyboard("{Control>}p{/Control}");
    const dialog = await screen.findByRole("dialog", { name: "Quick open" });
    const input = screen.getByRole("combobox", { name: "Open a file by name" });
    await userEvent.type(input, "main.rs");
    expect(await screen.findByRole("option", { name: "src/main.rs" })).toBeInTheDocument();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledWith("src/main.rs"));
    expect(dialog).not.toBeInTheDocument();
  });

  it("moves focus among file tabs with ArrowDown and ArrowUp", async () => {
    render(<CodeEditor />);
    const src = await screen.findByRole("option", { name: "src/" });
    src.focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("option", { name: "README.md" })).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(screen.getByRole("option", { name: "src/" })).toHaveFocus();
  });

  it("opens a file, edits it and saves the exact new text", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    expect(api.codeFileRead).toHaveBeenCalledWith("README.md");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    const view = editorView();
    view.dispatch({ changes: { from: view.state.doc.length, insert: "More text.\n" } });

    expect(await screen.findByText("· unsaved")).toBeInTheDocument();
    await waitFor(() => expect(isEditorDirty()).toBe(true));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "# Demo\nMore text.\n", DEMO, "# Demo\n"));
    expect(await screen.findByText("Saved README.md.")).toBeInTheDocument();
    expect(screen.queryByText("· unsaved")).not.toBeInTheDocument();
    await waitFor(() => expect(isEditorDirty()).toBe(false));
  });

  it("restores a localStorage draft when the same file opens again", async () => {
    writeEditorDraft({
      path: "README.md",
      text: "Draft from last session\n",
      saved: "# Demo\n",
      root: DEMO,
    });
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("Draft from last session"));
    expect(screen.getByText("· unsaved")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(EDITOR_DRAFT_RESTORED);
    expect(isEditorDirty()).toBe(true);
  });

  it("keeps the newest text as the draft once typing pauses, not the first keystroke", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    vi.useFakeTimers();
    try {
      const view = editorView();
      act(() => view.dispatch({ changes: { from: 0, insert: "a" } }));
      act(() => view.dispatch({ changes: { from: 1, insert: "b" } }));
      act(() => view.dispatch({ changes: { from: 2, insert: "c" } }));
      expect(readEditorDraft()).toBeNull();
      act(() => vi.advanceTimersByTime(DRAFT_DELAY_MS + 100));
      expect(readEditorDraft()).toEqual({ path: "README.md", text: "abc# Demo\n", saved: "# Demo\n", root: DEMO });
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops the kept draft once the edits are undone back to the file", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    vi.useFakeTimers();
    try {
      const view = editorView();
      act(() => view.dispatch({ changes: { from: 0, insert: "x" } }));
      act(() => vi.advanceTimersByTime(DRAFT_DELAY_MS + 100));
      expect(readEditorDraft()).toEqual({ path: "README.md", text: "x# Demo\n", saved: "# Demo\n", root: DEMO });
      act(() => view.dispatch({ changes: { from: 0, to: 1, insert: "" } }));
      act(() => vi.advanceTimersByTime(DRAFT_DELAY_MS + 100));
      expect(readEditorDraft()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the draft at once when the window is closed before typing pauses", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "y" } }));
    expect(readEditorDraft()).toBeNull();
    act(() => {
      window.dispatchEvent(new Event("pagehide"));
    });
    expect(readEditorDraft()).toEqual({ path: "README.md", text: "y# Demo\n", saved: "# Demo\n", root: DEMO });
  });

  it("never restores another project's draft into a file with the same path", async () => {
    writeEditorDraft({ path: "README.md", text: "Other project\n", saved: "# Demo\n", root: "/home/user/other" });
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    expect(screen.queryByText("· unsaved")).not.toBeInTheDocument();
    expect(screen.queryByText(EDITOR_DRAFT_RESTORED)).not.toBeInTheDocument();
    expect(isEditorDirty()).toBe(false);
    pressSave();
    await settle();
    expect(api.codeFileWrite).not.toHaveBeenCalled();
    expect(readEditorDraft()?.root).toBe("/home/user/other");
  });

  it("asks before bringing back a draft made before the file changed on disk", async () => {
    writeEditorDraft({ path: "README.md", text: "Old draft\n", saved: "# Old\n", root: DEMO });
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    const ask = screen.getByRole("group", { name: EDITOR_DRAFT_STALE });
    expect(isEditorDirty()).toBe(false);
    expect(readEditorDraft()?.text).toBe("Old draft\n");

    await userEvent.click(within(ask).getByRole("button", { name: "Use the file on disk" }));
    expect(readEditorDraft()).toBeNull();
    expect(screen.queryByRole("group", { name: EDITOR_DRAFT_STALE })).toBeNull();
    expect(editorText()).toBe("# Demo");
  });

  it("Keep my edits brings an older draft back as unsaved text over the newer file", async () => {
    writeEditorDraft({ path: "README.md", text: "Old draft\n", saved: "# Old\n", root: DEMO });
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    await userEvent.click(
      within(screen.getByRole("group", { name: EDITOR_DRAFT_STALE })).getByRole("button", { name: "Keep my edits" }),
    );
    expect(editorText()).toBe("Old draft");
    expect(await screen.findByText("· unsaved")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: EDITOR_DRAFT_STALE })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "Old draft\n", DEMO, "# Demo\n"));
  });

  it("asks before throwing away unsaved edits when another file is picked", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    const view = editorView();
    view.dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");

    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    await userEvent.click(await screen.findByRole("option", { name: "main.rs" }));
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toBeInTheDocument();
    expect(api.codeFileRead).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Keep editing" }));
    expect(screen.queryByRole("group", { name: EDITOR_DISCARD })).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("option", { name: "main.rs" }));
    await userEvent.click(screen.getByRole("button", { name: "Discard and open src/main.rs" }));
    await waitFor(() => expect(editorText()).toBe("fn main() {}"));
    expect(api.codeFileWrite).not.toHaveBeenCalled();
  });

  it("saves edits first when Save and open is chosen on the discard confirmation card", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "Edited " } });
    await screen.findByText("· unsaved");

    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    await userEvent.click(await screen.findByRole("option", { name: "main.rs" }));
    await userEvent.click(screen.getByRole("button", { name: "Save and open src/main.rs" }));

    await waitFor(() =>
      expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "Edited # Demo\n", DEMO, "# Demo\n"),
    );
    expect(api.codeFileWrite).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledWith("src/main.rs"));
    await waitFor(() => expect(editorText()).toBe("fn main() {}"));
  });

  it("saves edits first when Save and close is chosen, and keeps the file open if saving fails", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "Edited " } });
    await screen.findByText("· unsaved");

    api.codeFileWrite.mockRejectedValueOnce("Disk full");
    await userEvent.click(screen.getByRole("button", { name: "Close README.md" }));
    await userEvent.click(screen.getByRole("button", { name: "Save and close" }));
    expect(await screen.findByText("Disk full")).toBeInTheDocument();
    expect(editorText()).toBe("Edited # Demo");

    api.codeFileWrite.mockResolvedValueOnce({ path: "README.md", text: "Edited # Demo\n", root: DEMO });
    await userEvent.click(screen.getByRole("button", { name: "Save and close" }));
    await waitFor(() =>
      expect(api.codeFileWrite).toHaveBeenLastCalledWith("README.md", "Edited # Demo\n", DEMO, "# Demo\n"),
    );
    await waitFor(() => expect(screen.getByText(EDITOR_EMPTY)).toBeInTheDocument());
  });

  it("keeps unsaved edits while the Code page is hidden", async () => {
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "Draft " } });
    rerender(<Page shown={false} />);
    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("Draft # Demo"));
    expect(screen.getByText("· unsaved")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "Draft # Demo\n", DEMO, "# Demo\n"));
  });

  it("the close prompt can still save or discard edits while the Code page is hidden", async () => {
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "Draft " } });
    await waitFor(() => expect(isEditorDirty()).toBe(true));
    rerender(<Page shown={false} />);
    await settle();

    await act(async () => {
      await editorCloseHandlers()?.save();
    });
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "Draft # Demo\n", DEMO, "# Demo\n");
    expect(isEditorDirty()).toBe(false);

    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("Draft # Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "More " } });
    await waitFor(() => expect(isEditorDirty()).toBe(true));
    rerender(<Page shown={false} />);
    await settle();
    act(() => editorCloseHandlers()?.discard());
    expect(isEditorDirty()).toBe(false);
    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("Draft # Demo"));
    expect(screen.queryByText("· unsaved")).not.toBeInTheDocument();
  });

  it("an editor that is gone for good leaves no unsaved mark behind", async () => {
    const { unmount } = render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await waitFor(() => expect(isEditorDirty()).toBe(true));
    unmount();
    await settle();
    expect(isEditorDirty()).toBe(false);
    expect(editorCloseHandlers()).toBeNull();
  });

  it("shows the backend's refusal for a path outside the project", async () => {
    api.codeFileRead.mockRejectedValueOnce("That file is outside this workspace.");
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    expect(await screen.findByText("That file is outside this workspace.")).toBeInTheDocument();
    expect(screen.getByText(EDITOR_EMPTY)).toBeInTheDocument();
  });

  it("sends the project folder the file was opened from, and keeps the edits when the save is refused", async () => {
    const changed = "The project folder changed since this file was opened. Nothing was saved.";
    api.codeFileRead.mockResolvedValue({ path: "README.md", text: "# Project A\n", root: "/home/user/project-a" });
    api.codeFileWrite.mockRejectedValue(changed);
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Project A"));
    editorView().dispatch({ changes: { from: 0, insert: "DRAFT " } });
    // Settings picked another project folder meanwhile.
    rerender(<Page shown={false} />);
    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("DRAFT # Project A"));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledTimes(1));
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "DRAFT # Project A\n", "/home/user/project-a", "# Project A\n");
    expect(await screen.findByRole("status")).toHaveTextContent(changed);
    expect(editorText()).toBe("DRAFT # Project A");
    expect(screen.getByText("· unsaved")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
  });

  it("asks before a slow open replaces edits typed while it was on its way", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));

    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    await userEvent.click(screen.getByRole("option", { name: "slow.txt" }));
    editorView().dispatch({ changes: { from: 0, insert: "typed meanwhile " } });
    await screen.findByText("· unsaved");
    slow.resolve({ path: "slow.txt", text: "slow text\n", root: DEMO });
    await settle();

    expect(editorText()).toBe("typed meanwhile # Demo");
    expect(document.querySelector(".code-editor-path")).toHaveTextContent("README.md · unsaved");
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Discard and open slow.txt" }));
    await waitFor(() => expect(editorText()).toBe("fn main() {}"));
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^slow\.txt$/);
    expect(api.codeFileWrite).not.toHaveBeenCalled();
  });

  it("the newest pick wins when an older file answers last", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    await userEvent.click(await screen.findByRole("option", { name: "slow.txt" }));
    api.codeFileRead.mockResolvedValueOnce({ path: "b.rs", text: "fn b() {}\n", root: DEMO });
    await userEvent.click(screen.getByRole("option", { name: "b.rs" }));
    await waitFor(() => expect(editorText()).toBe("fn b() {}"));
    slow.resolve({ path: "slow.txt", text: "slow text\n", root: DEMO });
    await settle();
    expect(editorText()).toBe("fn b() {}");
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^b\.rs$/);
    expect(screen.getByRole("option", { name: "b.rs" })).toHaveAttribute("aria-selected", "true");
  });

  it("a slow open that fails after a newer pick says nothing", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    await userEvent.click(await screen.findByRole("option", { name: "slow.txt" }));
    api.codeFileRead.mockResolvedValueOnce({ path: "b.rs", text: "fn b() {}\n", root: DEMO });
    await userEvent.click(screen.getByRole("option", { name: "b.rs" }));
    await waitFor(() => expect(editorText()).toBe("fn b() {}"));
    slow.reject("That file is too big to edit here (the limit is 512 KB).");
    await settle();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("a save that lands after another file was opened leaves that file's edits unsaved and guarded", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");

    const slowSave = deferred<CodeFileText>();
    api.codeFileWrite.mockReturnValueOnce(slowSave.promise);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "x# Demo\n", DEMO, "# Demo\n");
    await userEvent.click(screen.getByRole("option", { name: "b.rs" }));
    await userEvent.click(screen.getByRole("button", { name: "Discard and open b.rs" }));
    await waitFor(() => expect(editorText()).toBe("fn main() {}"));
    editorView().dispatch({ changes: { from: 0, insert: "// mine\n" } });
    await waitFor(() => expect(document.querySelector(".code-editor-path")).toHaveTextContent("b.rs · unsaved"));

    slowSave.resolve({ path: "README.md", text: "x# Demo\n", root: DEMO });
    expect(await screen.findByText("Saved README.md.")).toBeInTheDocument();
    expect(document.querySelector(".code-editor-path")).toHaveTextContent("b.rs · unsaved");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await userEvent.click(screen.getByRole("option", { name: "slow.txt" }));
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toHaveTextContent("b.rs has edits that aren't saved.");
    expect(api.codeFileRead).toHaveBeenCalledTimes(2);
    expect(api.codeFileWrite).toHaveBeenCalledTimes(1);
  });

  it("a save that lands after another file was opened leaves that untouched file clean", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");

    const slowSave = deferred<CodeFileText>();
    api.codeFileWrite.mockReturnValueOnce(slowSave.promise);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await userEvent.click(screen.getByRole("option", { name: "b.rs" }));
    await userEvent.click(screen.getByRole("button", { name: "Discard and open b.rs" }));
    await waitFor(() => expect(editorText()).toBe("fn main() {}"));

    slowSave.resolve({ path: "README.md", text: "x# Demo\n", root: DEMO });
    expect(await screen.findByText("Saved README.md.")).toBeInTheDocument();
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^b\.rs$/);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    // The text an edit is compared with is still b.rs's own.
    editorView().dispatch({ changes: { from: 0, insert: "y" } });
    await waitFor(() => expect(document.querySelector(".code-editor-path")).toHaveTextContent("b.rs · unsaved"));
    editorView().dispatch({ changes: { from: 0, to: 1 } });
    await waitFor(() => expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^b\.rs$/));
    expect(api.codeFileWrite).toHaveBeenCalledTimes(1);
  });

  it("picking the open file again drops a slower file still on its way", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    await userEvent.click(screen.getByRole("option", { name: "slow.txt" }));
    await userEvent.click(screen.getByRole("option", { name: "README.md" }));
    slow.resolve({ path: "slow.txt", text: "slow text\n", root: DEMO });
    await settle();
    expect(editorText()).toBe("# Demo");
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^README\.md$/);
    expect(api.codeFileRead).toHaveBeenCalledTimes(2);
  });

  it("a file that arrives while the Code page is hidden is on screen when the page shows again", async () => {
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    rerender(<Page shown={false} />);
    slow.resolve({ path: "README.md", text: "# Read while away\n", root: DEMO });
    await settle();
    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("# Read while away"));
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^README\.md$/);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("a save that lands while the Code page is hidden leaves the file clean", async () => {
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");
    const slowSave = deferred<CodeFileText>();
    api.codeFileWrite.mockReturnValueOnce(slowSave.promise);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "x# Demo\n", DEMO, "# Demo\n");

    rerender(<Page shown={false} />);
    slowSave.resolve({ path: "README.md", text: "x# Demo\n", root: DEMO });
    await settle();
    rerender(<Page shown />);
    await waitFor(() => expect(editorText()).toBe("x# Demo"));
    expect(screen.getByRole("status")).toHaveTextContent(/^Saved README\.md\.$/);
    expect(document.querySelector(".code-editor-path")).toHaveTextContent(/^README\.md$/);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("shows a refused save right under the file's name, above the editor", async () => {
    api.codeFileWrite.mockRejectedValue("That file is too big to edit here (the limit is 512 KB).");
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await userEvent.click(await screen.findByRole("button", { name: "Save" }));
    const note = await screen.findByRole("status");
    expect(note).toHaveTextContent("That file is too big to edit here (the limit is 512 KB).");
    const pane = document.querySelector(".code-editor-pane") as HTMLElement;
    expect(pane.contains(note)).toBe(true);
    expect(note.previousElementSibling).toBe(document.querySelector(".code-editor-bar"));
    const editor = document.querySelector(".code-editor-host") as HTMLElement;
    expect(note.compareDocumentPosition(editor) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  });

  it("moves focus to Keep editing when the discard card appears", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");
    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    await userEvent.click(await screen.findByRole("option", { name: "main.rs" }));
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Keep editing" }));
  });

  it("a discard card raised by a late file leaves focus in the editor, so typing goes on", async () => {
    api.codeFilesList.mockResolvedValue(WIDE);
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));

    const slow = deferred<CodeFileText>();
    api.codeFileRead.mockReturnValueOnce(slow.promise);
    await userEvent.click(screen.getByRole("option", { name: "slow.txt" }));
    // The person goes back to typing while the file is on its way.
    act(() => editorView().focus());
    const typing = document.querySelector(".cm-content");
    expect(document.activeElement).toBe(typing);
    editorView().dispatch({ changes: { from: 0, insert: "hello " } });
    await screen.findByText("· unsaved");
    slow.resolve({ path: "slow.txt", text: "slow text\n", root: DEMO });
    await settle();

    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toHaveTextContent("README.md has edits that aren't saved.");
    expect(document.activeElement).toBe(typing);
    expect(editorText()).toBe("hello # Demo");

    // A card the person asks for with a click still takes focus.
    await userEvent.click(screen.getByRole("option", { name: "b.rs" }));
    expect(screen.getByRole("button", { name: "Discard and open b.rs" })).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Keep editing" }));
  });

  it("Ctrl+S saves an edit once and does nothing for an unchanged file", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    pressSave();
    pressSave();
    await settle();
    expect(api.codeFileWrite).toHaveBeenCalledTimes(0);
    expect(screen.queryByRole("status")).toBeNull();

    editorView().dispatch({ changes: { from: 0, insert: "x" } });
    await screen.findByText("· unsaved");
    pressSave();
    expect(await screen.findByText("Saved README.md.")).toBeInTheDocument();
    pressSave();
    await settle();
    expect(api.codeFileWrite).toHaveBeenCalledTimes(1);
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "x# Demo\n", DEMO, "# Demo\n");
  });

  it("Ctrl+F opens the find/replace panel", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    expect(document.querySelector(".cm-panel.cm-search")).toBeNull();
    pressFind();
    await waitFor(() => expect(document.querySelector(".cm-panel.cm-search")).toBeTruthy());
    const find = document.querySelector('.cm-panel.cm-search input[name="search"]') as HTMLInputElement | null;
    expect(find).toBeTruthy();
  });

  it("typing an opening bracket inserts its closing pair", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    const view = editorView();
    const pos = view.state.doc.length;
    act(() => {
      view.dispatch({ selection: { anchor: pos } });
      // Drive the closeBrackets inputHandler (jsdom does not type into cm-content cleanly).
      const handled = view.state
        .facet(EditorView.inputHandler)
        .some((handler) => handler(view, pos, pos, "(", () => view.state.update({})));
      expect(handled).toBe(true);
    });
    expect(view.state.doc.toString()).toBe("# Demo\n()");
    expect(view.state.selection.main.head).toBe(view.state.doc.length - 1);
  });

  it("keeps Windows line endings on save, and an undone edit leaves the file clean", async () => {
    api.codeFileRead.mockResolvedValue({ path: "README.md", text: "one\r\ntwo\r\n", root: DEMO });
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("onetwo"));
    expect(screen.queryByText("· unsaved")).toBeNull();

    const view = editorView();
    view.dispatch({ changes: { from: 0, insert: "X" } });
    await screen.findByText("· unsaved");
    view.dispatch({ changes: { from: 0, to: 1 } });
    await waitFor(() => expect(screen.queryByText("· unsaved")).toBeNull());

    // Pasted text arrives with plain line feeds; the file keeps its own ending.
    view.dispatch({ changes: { from: view.state.doc.length, insert: "three\nX" } });
    await userEvent.click(await screen.findByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledTimes(1));
    expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "one\r\ntwo\r\nthree\r\nX", DEMO, "one\r\ntwo\r\n");
    expect(await screen.findByText("Saved README.md.")).toBeInTheDocument();
    expect(screen.queryByText("· unsaved")).toBeNull();
  });

  it("comes back to the folder that was open, and lists it again when asked to refresh", async () => {
    function Page({ shown, refresh }: { shown: boolean; refresh: number }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor refresh={refresh} />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "src/" }));
    expect(await screen.findByRole("option", { name: "main.rs" })).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], ["src"]]);

    rerender(<Page shown={false} refresh={0} />);
    rerender(<Page shown refresh={0} />);
    await waitFor(() => expect(api.codeFilesList).toHaveBeenCalledTimes(3));
    await settle();
    expect(api.codeFilesList).toHaveBeenLastCalledWith("src");
    expect(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "src" })).toBeDisabled();

    // A file made outside the app shows after Refresh.
    api.codeFilesList.mockResolvedValue({
      path: "src",
      entries: [...SRC.entries, { name: "new.rs", path: "src/new.rs", dir: false }],
      more: false,
    });
    rerender(<Page shown refresh={1} />);
    expect(await screen.findByRole("option", { name: "new.rs" })).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], ["src"], ["src"], ["src"]]);
  });

  it("tells right away when a Refresh finds the file changed under unsaved edits, and keeps them", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    api.codeFileRead.mockResolvedValueOnce({ path: "README.md", text: "# Agent\n", root: DEMO });
    rerender(<CodeEditor refresh={1} />);
    expect(await screen.findByRole("group", { name: EDITOR_CHANGED })).toBeInTheDocument();
    expect(editorText()).toBe("x# Demo");
    expect(screen.getByText("· unsaved")).toBeInTheDocument();
    expect(api.codeFileWrite).not.toHaveBeenCalled();

    // The other app puts the file back: nothing is left to warn about.
    rerender(<CodeEditor refresh={2} />);
    await waitFor(() => expect(screen.queryByRole("group", { name: EDITOR_CHANGED })).toBeNull());
    expect(editorText()).toBe("x# Demo");
  });

  it("the changed-on-disk card goes away once the edits are undone", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    api.codeFileRead.mockResolvedValueOnce({ path: "README.md", text: "# Agent\n", root: DEMO });
    rerender(<CodeEditor refresh={1} />);
    expect(await screen.findByRole("group", { name: EDITOR_CHANGED })).toBeInTheDocument();
    act(() => editorView().dispatch({ changes: { from: 0, to: 1, insert: "" } }));
    await waitFor(() => expect(screen.queryByRole("group", { name: EDITOR_CHANGED })).toBeNull());
  });

  it("a Refresh that finds only new line endings makes the next save to them", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    api.codeFileRead.mockResolvedValueOnce({ path: "README.md", text: "# Demo\r\n", root: DEMO });
    rerender(<CodeEditor refresh={1} />);
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledTimes(2));
    await settle();
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    pressSave();
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenCalledWith("README.md", "x# Demo\r\n", DEMO, "# Demo\r\n"));
  });

  it("a Refresh under unsaved edits of an unchanged file says nothing", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    rerender(<CodeEditor refresh={1} />);
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.queryByRole("group", { name: EDITOR_CHANGED })).toBeNull();
    expect(editorText()).toBe("x# Demo");
  });

  it("a save refused for a change on disk offers Compare, and Keep mine saves over it", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    api.codeFileWrite.mockRejectedValueOnce(CHANGED_ON_DISK);
    pressSave();
    const card = await screen.findByRole("group", { name: EDITOR_CHANGED });
    expect(api.codeFileWrite).toHaveBeenLastCalledWith("README.md", "x# Demo\n", DEMO, "# Demo\n");
    expect(screen.getByText("· unsaved")).toBeInTheDocument();
    expect(screen.queryByText(CHANGED_ON_DISK)).toBeNull();

    api.codeFileRead.mockResolvedValueOnce({ path: "README.md", text: "# Agent\n", root: DEMO });
    await userEvent.click(within(card).getByRole("button", { name: "Compare" }));
    const diff = await within(card).findByRole("region", { name: "Diff of README.md" });
    expect(diff).toHaveTextContent("# Agent");
    expect(diff).toHaveTextContent("x# Demo");

    await userEvent.click(within(card).getByRole("button", { name: "Keep mine" }));
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenLastCalledWith("README.md", "x# Demo\n", DEMO, null));
    await waitFor(() => expect(screen.queryByRole("group", { name: EDITOR_CHANGED })).toBeNull());
    expect(screen.queryByText("· unsaved")).toBeNull();
  });

  it("Use theirs drops the edits and opens the file as it is on disk, and the next save is made to it", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorText()).toBe("# Demo"));
    act(() => editorView().dispatch({ changes: { from: 0, insert: "x" } }));
    api.codeFileWrite.mockRejectedValueOnce(CHANGED_ON_DISK);
    pressSave();
    const card = await screen.findByRole("group", { name: EDITOR_CHANGED });
    api.codeFileRead.mockResolvedValue({ path: "README.md", text: "# Agent\n", root: DEMO });
    await userEvent.click(within(card).getByRole("button", { name: "Use theirs" }));
    await waitFor(() => expect(editorText()).toBe("# Agent"));
    expect(screen.queryByRole("group", { name: EDITOR_CHANGED })).toBeNull();
    expect(screen.queryByText("· unsaved")).toBeNull();
    act(() => editorView().dispatch({ changes: { from: 0, insert: "y" } }));
    pressSave();
    await waitFor(() => expect(api.codeFileWrite).toHaveBeenLastCalledWith("README.md", "y# Agent\n", DEMO, "# Agent\n"));
  });

  it("a slow Refresh does not put back the folder the person has since left", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await screen.findByRole("option", { name: "src/" });
    const slow = deferred<CodeFileListing>();
    api.codeFilesList.mockReturnValueOnce(slow.promise);
    rerender(<CodeEditor refresh={1} />);
    await waitFor(() => expect(api.codeFilesList.mock.calls).toEqual([[""], [""]]));
    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    expect(await screen.findByRole("option", { name: "main.rs" })).toBeInTheDocument();

    slow.resolve(ROOT);
    await settle();
    expect(screen.getByRole("option", { name: "main.rs" })).toBeInTheDocument();
    expect(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "src" })).toBeDisabled();
    expect(api.codeFilesList.mock.calls).toEqual([[""], [""], ["src"]]);
  });

  it("a slow Refresh that fails after another folder was opened says nothing", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await screen.findByRole("option", { name: "src/" });
    const slow = deferred<CodeFileListing>();
    api.codeFilesList.mockReturnValueOnce(slow.promise);
    rerender(<CodeEditor refresh={1} />);
    await waitFor(() => expect(api.codeFilesList).toHaveBeenCalledTimes(2));
    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    await screen.findByRole("option", { name: "main.rs" });
    slow.reject("The project folder can't be read.");
    await settle();
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByRole("option", { name: "main.rs" })).toBeInTheDocument();
  });

  it("the folder opened last wins when an older folder answers after it", async () => {
    const deep: CodeFileListing = { path: "docs", entries: [{ name: "guide.md", path: "docs/guide.md", dir: false }], more: false };
    api.codeFilesList.mockResolvedValueOnce({
      path: "",
      entries: [...ROOT.entries, { name: "docs", path: "docs", dir: true }],
      more: false,
    });
    render(<CodeEditor />);
    const slow = deferred<CodeFileListing>();
    api.codeFilesList.mockReturnValueOnce(slow.promise);
    await userEvent.click(await screen.findByRole("option", { name: "src/" }));
    api.codeFilesList.mockResolvedValueOnce(deep);
    await userEvent.click(screen.getByRole("option", { name: "docs/" }));
    expect(await screen.findByRole("option", { name: "guide.md" })).toBeInTheDocument();
    slow.resolve(SRC);
    await settle();
    expect(screen.getByRole("option", { name: "guide.md" })).toBeInTheDocument();
    expect(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "docs" })).toBeDisabled();
  });

  it("an older folder that fails after a newer one opened says nothing", async () => {
    api.codeFilesList.mockResolvedValueOnce({
      path: "",
      entries: [...ROOT.entries, { name: "docs", path: "docs", dir: true }],
      more: false,
    });
    render(<CodeEditor />);
    const slow = deferred<CodeFileListing>();
    api.codeFilesList.mockReturnValueOnce(slow.promise);
    await userEvent.click(await screen.findByRole("option", { name: "src/" }));
    api.codeFilesList.mockResolvedValueOnce({ path: "docs", entries: [{ name: "guide.md", path: "docs/guide.md", dir: false }], more: false });
    await userEvent.click(screen.getByRole("option", { name: "docs/" }));
    await screen.findByRole("option", { name: "guide.md" });
    slow.reject("That folder isn't there.");
    await settle();
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByRole("option", { name: "guide.md" })).toBeInTheDocument();
    expect(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "docs" })).toBeDisabled();
  });

  it("falls back to the top folder when the open folder is gone", async () => {
    function Page({ shown }: { shown: boolean }) {
      return (
        <Activity mode={shown ? "visible" : "hidden"}>
          <CodeEditor />
        </Activity>
      );
    }
    const { rerender } = render(<Page shown />);
    await userEvent.click(await screen.findByRole("option", { name: "src/" }));
    await screen.findByRole("option", { name: "main.rs" });
    api.codeFilesList.mockImplementation((p) => (p === "src" ? Promise.reject("That folder isn't there.") : Promise.resolve(ROOT)));
    rerender(<Page shown={false} />);
    rerender(<Page shown />);
    expect(await screen.findByRole("option", { name: "src/" })).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], ["src"], ["src"], [""]]);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("says a list error once when the top folder itself can't be read", async () => {
    api.codeFilesList.mockRejectedValue("The project folder can't be read.");
    render(<CodeEditor />);
    expect(await screen.findByRole("status")).toHaveTextContent("The project folder can't be read.");
    expect(api.codeFilesList.mock.calls).toEqual([[""]]);
  });

  it("knows a file whose every line ends in CRLF from one with mixed or other endings", () => {
    expect(usesCrlf("one\r\ntwo\r\n")).toBe(true);
    expect(usesCrlf("one\r\ntwo")).toBe(true);
    expect(usesCrlf("one\r\ntwo\n")).toBe(false);
    expect(usesCrlf("one\rtwo\r\n")).toBe(false);
    expect(usesCrlf("one\ntwo\n")).toBe(false);
    expect(usesCrlf("one line")).toBe(false);
    expect(usesCrlf("")).toBe(false);
  });

  // WebKit before Safari 16.4 (an older system webview) cannot parse a regex
  // lookbehind: the file that holds one fails to load at all.
  it("no UI source uses a regex lookbehind", () => {
    expect(Object.keys(sources)).toContain("./CodeEditor.tsx");
    expect(Object.keys(sources).length).toBeGreaterThan(20);
    expect(Object.values(sources).every((src) => typeof src === "string")).toBe(true);
    const hits = Object.entries(sources)
      .filter(([, src]) => /\(\?<[!=]/.test(src))
      .map(([file]) => file);
    expect(hits).toEqual([]);
  });

  it("opens a jump target at line_start", async () => {
    api.codeFileRead.mockResolvedValue({
      path: "src/review.rs",
      text: "one\ntwo\nthree\nfour\n",
      root: DEMO,
    });
    render(<CodeEditor jump={{ path: "src/review.rs", line: 3, n: 1 }} />);
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledWith("src/review.rs"));
    await waitFor(() => {
      const view = editorView();
      expect(view.state.doc.lineAt(view.state.selection.main.head).number).toBe(3);
    });
  });

  it("picks syntax by extension and finds a parent folder", async () => {
    expect(await languageName("src/lib.rs")).toBe("rust");
    expect(await languageName("ui/App.tsx")).toBe("typescript");
    expect(await languageName("ui/app.js")).toBe("javascript");
    expect(await languageName("README.md")).toBe("markdown");
    expect(await languageName("package.json")).toBe("json");
    expect(await languageName("notes.txt")).toBe("");
    expect(await languageFor("notes.txt")).toEqual([]);
    expect(parentOf("src/a/b.rs")).toBe("src/a");
    expect(parentOf("src")).toBe("");
  });

  it("maps common extensions to lazy language packs", async () => {
    expect(await languageName("app.py")).toBe("python");
    expect(await languageName("main.go")).toBe("go");
    expect(await languageName("index.html")).toBe("html");
    expect(await languageName("page.htm")).toBe("html");
    expect(await languageName("styles.css")).toBe("css");
    expect(await languageName("config.yaml")).toBe("yaml");
    expect(await languageName("config.yml")).toBe("yaml");
    expect(await languageName("Cargo.toml")).toBe("toml");
    expect(await languageName("query.sql")).toBe("sql");
    expect(await languageName("run.sh")).toBe("shell");
    expect(await languageName("run.bash")).toBe("shell");
    expect(await languageName("run.zsh")).toBe("shell");
    expect(await languageName("main.c")).toBe("cpp");
    expect(await languageName("main.h")).toBe("cpp");
    expect(await languageName("main.cpp")).toBe("cpp");
    expect(await languageName("main.cc")).toBe("cpp");
    expect(await languageName("main.cxx")).toBe("cpp");
    expect(await languageName("main.hpp")).toBe("cpp");
    expect(await languageName("App.java")).toBe("java");
    expect(await languageName("index.php")).toBe("php");
    expect(await languageName("mystery.unknown")).toBe("");
    expect(await languageFor("mystery.unknown")).toEqual([]);
  });

  it("shows an empty folder note when listing has no entries", async () => {
    api.codeFilesList.mockResolvedValue({ path: "", entries: [], more: false });
    render(<CodeEditor />);
    expect(await screen.findByText("No files in this folder.")).toBeInTheDocument();
  });

  it("renders only the first page of a 10,000-entry folder and loads remaining pages on scroll", async () => {
    const ALL_10K = Array.from({ length: 10_000 }, (_, i) => {
      const name = `file-${String(i).padStart(4, "0")}.rs`;
      return { name, path: name, dir: false };
    });
    api.codeFilesList.mockImplementation(async (folderPath, offset = 0) => {
      expect(folderPath).toBe("");
      const slice = ALL_10K.slice(offset, offset + FILE_PAGE_SIZE);
      return {
        path: "",
        entries: slice,
        more: offset + slice.length < ALL_10K.length,
        total: ALL_10K.length,
      };
    });

    const t0 = performance.now();
    render(<CodeEditor />);
    const tree = await screen.findByRole("listbox", { name: "Project files" });
    expect(await within(tree).findByRole("option", { name: "file-0000.rs" })).toBeInTheDocument();
    const elapsedMs = performance.now() - t0;
    expect(elapsedMs).toBeLessThan(2000);

    // First page only: 200 entries rendered, not all 10,000.
    expect(within(tree).getAllByRole("option")).toHaveLength(FILE_PAGE_SIZE);
    expect(within(tree).queryByRole("option", { name: "file-0200.rs" })).toBeNull();
    expect(within(tree).getByText("Showing 200 of 10000")).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""]]);

    // Scrolling near the bottom of .code-tree loads page 2 (entries 200..399).
    Object.defineProperty(tree, "clientHeight", { value: 400, configurable: true });
    Object.defineProperty(tree, "scrollHeight", { value: 2000, configurable: true });
    Object.defineProperty(tree, "scrollTop", { value: 1600, configurable: true });
    act(() => {
      tree.dispatchEvent(new Event("scroll", { bubbles: true }));
    });

    expect(await within(tree).findByRole("option", { name: "file-0200.rs" })).toBeInTheDocument();
    expect(within(tree).getAllByRole("option")).toHaveLength(FILE_PAGE_SIZE * 2);
    expect(within(tree).queryByRole("option", { name: "file-0400.rs" })).toBeNull();
    expect(within(tree).getByText("Showing 400 of 10000")).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], ["", 200]]);

    // Clicking "Load more" loads page 3 (entries 400..599).
    await userEvent.click(within(tree).getByRole("button", { name: "Load more" }));
    expect(await within(tree).findByRole("option", { name: "file-0400.rs" })).toBeInTheDocument();
    expect(within(tree).getAllByRole("option")).toHaveLength(FILE_PAGE_SIZE * 3);
    expect(within(tree).getByText("Showing 600 of 10000")).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], ["", 200], ["", 400]]);
  });

  it("drops a stale next-page answer if the person opened another folder meanwhile", async () => {
    const page1 = Array.from({ length: FILE_PAGE_SIZE }, (_, i) => ({
      name: `a-${String(i).padStart(3, "0")}.rs`,
      path: `a-${String(i).padStart(3, "0")}.rs`,
      dir: false,
    }));
    const slowPage2 = deferred<CodeFileListing>();
    api.codeFilesList
      .mockResolvedValueOnce({
        path: "",
        entries: [{ name: "src", path: "src", dir: true }, ...page1.slice(0, FILE_PAGE_SIZE - 1)],
        more: true,
        total: 500,
      })
      .mockReturnValueOnce(slowPage2.promise)
      .mockResolvedValueOnce(SRC);

    render(<CodeEditor />);
    const tree = await screen.findByRole("listbox", { name: "Project files" });
    await within(tree).findByRole("option", { name: "src/" });

    await userEvent.click(within(tree).getByRole("button", { name: "Load more" }));
    await userEvent.click(within(tree).getByRole("option", { name: "src/" }));
    expect(await within(tree).findByRole("option", { name: "main.rs" })).toBeInTheDocument();

    slowPage2.resolve({
      path: "",
      entries: [{ name: "late.rs", path: "late.rs", dir: false }],
      more: false,
      total: 500,
    });
    await settle();
    expect(within(tree).queryByRole("option", { name: "late.rs" })).toBeNull();
    expect(within(tree).getByRole("option", { name: "main.rs" })).toBeInTheDocument();
  });

  it("offers a visible Quick open button and ignores Ctrl+P when inactive", async () => {
    const { rerender } = render(<CodeEditor active={false} />);
    await screen.findByRole("option", { name: "README.md" });

    await userEvent.keyboard("{Control>}p{/Control}");
    expect(screen.queryByRole("dialog", { name: "Quick open" })).toBeNull();

    rerender(<CodeEditor active />);
    await userEvent.click(screen.getByRole("button", { name: "Quick open" }));
    expect(screen.getByRole("dialog", { name: "Quick open" })).toBeVisible();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Quick open" })).toBeNull();
  });

  it("labels Quick open with ⌘P on a Mac user agent and Ctrl+P on Windows", async () => {
    const macSpy = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    );
    const { unmount } = render(<CodeEditor active />);
    try {
      expect(await screen.findByRole("button", { name: "Quick open" })).toHaveAttribute(
        "title",
        "Quick open (⌘P)",
      );
    } finally {
      unmount();
      macSpy.mockRestore();
    }

    const winSpy = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
    );
    try {
      render(<CodeEditor active />);
      expect(await screen.findByRole("button", { name: "Quick open" })).toHaveAttribute(
        "title",
        "Quick open (Ctrl+P)",
      );
    } finally {
      winSpy.mockRestore();
    }
  });

  it("tracks open file tabs, supports Revert, and guards closing a dirty tab", async () => {
    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("# Demo\n"));

    await userEvent.click(screen.getByRole("option", { name: "src/" }));
    await userEvent.click(await screen.findByRole("option", { name: "main.rs" }));
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("fn main() {}\n"));

    const openNav = screen.getByRole("navigation", { name: "Open files" });
    expect(within(openNav).getByRole("button", { name: "README.md" })).toBeVisible();
    expect(within(openNav).getByRole("button", { name: "main.rs" })).toHaveAttribute("aria-current", "true");

    // Edit and revert back to saved disk content.
    act(() => {
      const v = editorView();
      v.dispatch({ changes: { from: v.state.doc.length, insert: "// dirty edit" } });
    });
    expect(await screen.findByText("· unsaved")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Revert" }));
    expect(editorView().state.doc.toString()).toBe("fn main() {}\n");
    expect(screen.queryByText("· unsaved")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Reverted unsaved edits.");

    // Closing a dirty active tab prompts before discarding.
    act(() => {
      const v = editorView();
      v.dispatch({ changes: { from: v.state.doc.length, insert: "// close dirty" } });
    });
    await userEvent.click(within(openNav).getByRole("button", { name: "Close src/main.rs" }));
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Discard and close" }));
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("# Demo\n"));
    expect(within(openNav).queryByRole("button", { name: "main.rs" })).toBeNull();
  });

  it("auto-reloads a clean open file on refresh without overwriting dirty edits", async () => {
    const { rerender } = render(<CodeEditor refresh={0} />);
    await userEvent.click(await screen.findByRole("option", { name: "README.md" }));
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("# Demo\n"));

    api.codeFileRead.mockResolvedValue({ path: "README.md", text: "# Updated by agent\n", root: DEMO });
    rerender(<CodeEditor refresh={1} />);
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("# Updated by agent\n"));
    expect(screen.getByRole("status")).toHaveTextContent("Reloaded README.md from disk.");

    act(() => {
      const v = editorView();
      v.dispatch({ changes: { from: v.state.doc.length, insert: "// local work" } });
    });
    api.codeFileRead.mockResolvedValue({ path: "README.md", text: "# Disk change\n", root: DEMO });
    rerender(<CodeEditor refresh={2} />);
    await settle();
    expect(editorView().state.doc.toString()).toBe("# Updated by agent\n// local work");
  });

  it("disambiguates duplicate tab basenames, copies path, supports Quick open :line, middle-click close, and Escape on discard", async () => {
    clipboard.copyText.mockResolvedValue(true);
    api.codeFilesList.mockImplementation(async (dir) => {
      if (dir === "") {
        return {
          path: "",
          entries: [
            { name: "a", path: "a", dir: true },
            { name: "b", path: "b", dir: true },
            { name: "README.md", path: "README.md", dir: false },
          ],
          more: false,
        };
      }
      if (dir === "a") return { path: "a", entries: [{ name: "lib.rs", path: "a/lib.rs", dir: false }], more: false };
      if (dir === "b") return { path: "b", entries: [{ name: "lib.rs", path: "b/lib.rs", dir: false }], more: false };
      return { path: dir, entries: [], more: false };
    });
    api.codeFileRead.mockImplementation(async (p) => {
      if (p === "a/lib.rs") return { path: "a/lib.rs", text: "pub fn a() {}\n", root: DEMO };
      if (p === "b/lib.rs") return { path: "b/lib.rs", text: "pub fn b() {}\n", root: DEMO };
      return { path: "README.md", text: "line 1\nline 2\nline 3\n", root: DEMO };
    });

    render(<CodeEditor />);
    await userEvent.click(await screen.findByRole("option", { name: "a/" }));
    await userEvent.click(await screen.findByRole("option", { name: "lib.rs" }));
    await userEvent.click(within(screen.getByRole("navigation", { name: "Folder path" })).getByRole("button", { name: "Project" }));
    await userEvent.click(await screen.findByRole("option", { name: "b/" }));
    await userEvent.click(await screen.findByRole("option", { name: "lib.rs" }));

    const openNav = screen.getByRole("navigation", { name: "Open files" });
    expect(within(openNav).getByRole("button", { name: "a/lib.rs" })).toBeVisible();
    expect(within(openNav).getByRole("button", { name: "b/lib.rs" })).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Copy path" }));
    expect(clipboard.copyText).toHaveBeenCalledWith("b/lib.rs");
    expect(await screen.findByRole("status")).toHaveTextContent("Copied path.");

    // Middle-click closes a tab directly.
    const tabA = within(openNav).getByRole("button", { name: "a/lib.rs" });
    act(() => {
      tabA.dispatchEvent(new MouseEvent("auxclick", { button: 1, bubbles: true }));
    });
    await waitFor(() => expect(within(openNav).queryByRole("button", { name: "a/lib.rs" })).toBeNull());

    // Quick open with :line opens the file and jumps cursor to that line.
    await userEvent.click(screen.getByRole("button", { name: "Quick open" }));
    const combo = screen.getByRole("combobox", { name: "Open a file by name" });
    await userEvent.type(combo, "README.md:2{Enter}");
    await waitFor(() => expect(editorView().state.doc.toString()).toBe("line 1\nline 2\nline 3\n"));
    const head = editorView().state.selection.main.head;
    expect(editorView().state.doc.lineAt(head).number).toBe(2);

    // Dirty discard prompt can be dismissed with Escape.
    act(() => {
      const v = editorView();
      v.dispatch({ changes: { from: 0, insert: "dirty " } });
    });
    await userEvent.click(within(openNav).getByRole("button", { name: "Close README.md" }));
    expect(screen.getByRole("group", { name: EDITOR_DISCARD })).toBeVisible();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: EDITOR_DISCARD })).toBeNull();
  });
});
