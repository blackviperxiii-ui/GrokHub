import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaybookDraft, PlaybookPage, PlaybookRow } from "./api";

const api = vi.hoisted(() => ({
  getPlaybooks: vi.fn<() => Promise<PlaybookPage>>(),
  savePlaybook: vi.fn<(text: string) => Promise<[string, PlaybookPage]>>(),
  duplicatePlaybook: vi.fn<(id: string) => Promise<[string, PlaybookPage]>>(),
  resetPlaybook: vi.fn<(id: string) => Promise<PlaybookPage>>(),
  draftPlaybook: vi.fn<(requestId: string, description: string) => Promise<PlaybookDraft>>(),
  cancelPlaybookDraft: vi.fn<(requestId: string) => Promise<void>>(),
}));

vi.mock("./api", () => api);

import { editorCloseHandlers, editorDirtyPath, isEditorDirty, resetEditorDirtyForTests } from "./features/unsaved/editorDirty";
import { EDITOR_NOTE, NEW_DRAFT_NOTE, Playbooks, PLAYBOOKS_NOTE } from "./Playbooks";

const FILES: PlaybookRow = {
  id: "files",
  name: "Files",
  summary: "List what will change before touching anything.",
  source: "shipped",
  fits: "Fits task · files",
  steps: "6 steps, up to Risky, asks first",
  text: 'id = "files"\nname = "Files"\n',
};
const COPY: PlaybookRow = {
  ...FILES,
  id: "files-copy",
  name: "Files (copy)",
  source: "yours",
  text: 'id = "files-copy"\nname = "Files (copy)"\n',
};

function page(rows: PlaybookRow[], problems: string[] = []): PlaybookPage {
  return { rows, problems };
}

function card(name: string) {
  const list = within(screen.getByRole("list", { name: "All playbooks" }));
  return within(list.getByRole("listitem", { name }));
}

describe("Playbooks", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("offers Try again when the playbooks fail to load, and lists them once it works", async () => {
    api.getPlaybooks.mockRejectedValueOnce("playbooks folder unreadable").mockResolvedValue(page([FILES]));
    render(<Playbooks />);
    expect(await screen.findByRole("alert")).toHaveTextContent("playbooks folder unreadable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(api.getPlaybooks).toHaveBeenCalledTimes(2);
    await screen.findByRole("list", { name: "All playbooks" });
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(screen.queryByText("playbooks folder unreadable")).toBeNull();
  });

  describe("unsaved edits", () => {
    beforeEach(() => resetEditorDirtyForTests());

    async function edit() {
      api.getPlaybooks.mockResolvedValue(page([FILES]));
      const view = render(<Playbooks />);
      await screen.findByRole("list", { name: "All playbooks" });
      await userEvent.click(card("Files").getByRole("button", { name: "View / Edit" }));
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(screen.getByLabelText("Playbook TOML"), "# mine");
      expect(editorDirtyPath()).toBe("Playbook Files");
      return view;
    }

    it("the close prompt saves them, and says why when it can't", async () => {
      await edit();
      api.savePlaybook
        .mockRejectedValueOnce(new Error("Not saved: bad step"))
        .mockResolvedValueOnce(["Files", page([FILES])]);
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("Not saved: bad step"));
      expect(isEditorDirty()).toBe(true);
      expect(screen.getByRole("alert")).toHaveTextContent("Not saved: bad step");
      await act(() => editorCloseHandlers()!.save());
      expect(api.savePlaybook).toHaveBeenLastCalledWith(`${FILES.text}# mine`);
      expect(isEditorDirty()).toBe(false);
      expect(screen.queryByLabelText("Playbook TOML")).toBeNull();
    });

    it("Discard closes the editor, and leaving the page clears the mark", async () => {
      const view = await edit();
      act(() => editorCloseHandlers()!.discard());
      expect(isEditorDirty()).toBe(false);
      expect(screen.queryByLabelText("Playbook TOML")).toBeNull();
      view.unmount();
      const again = await edit();
      again.unmount();
      await act(async () => {});
      expect(isEditorDirty()).toBe(false);
    });

    it("a written draft counts before any edit, since it is saved nowhere", async () => {
      api.getPlaybooks.mockResolvedValue(page([FILES]));
      api.draftPlaybook.mockResolvedValue({ name: "Tidy", text: 'id = "tidy"', problem: null });
      render(<Playbooks />);
      await userEvent.click(await screen.findByRole("button", { name: "New playbook" }));
      await userEvent.type(screen.getByRole("textbox"), "tidy up{Enter}");
      await screen.findByLabelText("Playbook TOML");
      expect(editorDirtyPath()).toBe("Playbook Tidy");
    });
  });

  it("lists a built-in with what it fits and offers no Reset for it", async () => {
    api.getPlaybooks.mockResolvedValue(page([FILES], ["bad.toml: missing `id`"]));
    render(<Playbooks />);
    expect(await screen.findByText(PLAYBOOKS_NOTE)).toBeVisible();
    expect(screen.getByRole("group", { name: "Playbooks" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Playbooks" })).toBeNull();
    expect(screen.getByLabelText("Playbook count")).toHaveTextContent("1 playbook");
    expect(PLAYBOOKS_NOTE).toBe(
      "How the agent works through a task: look first, then safe steps, then risky ones, with a backup, a check and a way back. Risky steps are backed up first where they can be, then run; nothing waits for your OK.",
    );
    await screen.findByRole("list", { name: "All playbooks" });
    expect(card("Files").getByText("Built in")).toBeVisible();
    expect(card("Files").getByText("Fits task · files · 6 steps, up to Risky, asks first")).toBeVisible();
    expect(card("Files").getByRole("button", { name: "View / Edit" })).toBeVisible();
    expect(card("Files").queryByRole("button", { name: "Reset" })).toBeNull();
    expect(screen.getByText("Skipped bad.toml: missing `id`")).toBeVisible();
  });

  it("duplicates into the editor, keeps it open on a refused save, then saves and removes", async () => {
    api.getPlaybooks.mockResolvedValue(page([FILES]));
    api.duplicatePlaybook.mockResolvedValue(["files-copy", page([FILES, COPY])]);
    const tidy = { ...COPY, name: "Tidy files" };
    api.savePlaybook
      .mockRejectedValueOnce(new Error("Not saved: a step that deletes must be risky"))
      .mockResolvedValueOnce(["Tidy files", page([FILES, tidy])]);
    api.resetPlaybook.mockResolvedValue(page([FILES]));
    render(<Playbooks />);
    await screen.findByRole("list", { name: "All playbooks" });

    await userEvent.click(card("Files").getByRole("button", { name: "Duplicate" }));
    expect(api.duplicatePlaybook).toHaveBeenCalledWith("files");
    expect(screen.getByRole("status")).toHaveTextContent("Made Files (copy).");
    const editor = within(screen.getByRole("form", { name: "Edit Files (copy)" }));
    const box = editor.getByLabelText("Playbook TOML");
    expect(box).toHaveValue(COPY.text);

    await userEvent.click(editor.getByRole("button", { name: "Save" }));
    expect(api.savePlaybook).toHaveBeenLastCalledWith(COPY.text);
    expect(editor.getByRole("alert")).toHaveTextContent(/^Not saved: a step that deletes must be risky$/);
    expect(editor.getByRole("button", { name: "Save" })).toBeEnabled();
    expect(screen.getByRole("form", { name: "Edit Files (copy)" })).toBeVisible();

    await userEvent.type(box, "# tidy");
    await userEvent.click(editor.getByRole("button", { name: "Save" }));
    expect(api.savePlaybook).toHaveBeenLastCalledWith(`${COPY.text}# tidy`);
    expect(screen.queryByRole("form")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Saved playbook Tidy files.");
    expect(card("Tidy files").getByText("Yours")).toBeVisible();

    await userEvent.click(card("Tidy files").getByRole("button", { name: "Remove" }));
    expect(api.resetPlaybook).not.toHaveBeenCalled();
    const confirmRemove = within(screen.getByRole("group", { name: "Remove Tidy files?" }));
    await userEvent.click(confirmRemove.getByRole("button", { name: "Keep" }));
    expect(api.resetPlaybook).not.toHaveBeenCalled();
    await userEvent.click(card("Tidy files").getByRole("button", { name: "Remove" }));
    await userEvent.click(
      within(screen.getByRole("group", { name: "Remove Tidy files?" })).getByRole("button", { name: "Remove" }),
    );
    expect(api.resetPlaybook).toHaveBeenCalledWith("files-copy");
    expect(screen.getByRole("status")).toHaveTextContent("Removed Tidy files.");
  });

  it("resets an edited built-in back to the shipped one", async () => {
    api.getPlaybooks.mockResolvedValue(page([{ ...FILES, source: "edited", name: "My files" }]));
    api.resetPlaybook.mockResolvedValue(page([FILES]));
    render(<Playbooks />);
    await screen.findByRole("list", { name: "All playbooks" });
    expect(card("My files").getByText("Edited")).toBeVisible();
    await userEvent.click(card("My files").getByRole("button", { name: "Reset" }));
    expect(api.resetPlaybook).not.toHaveBeenCalled();
    await userEvent.click(
      within(screen.getByRole("group", { name: "Reset My files to built-in?" })).getByRole("button", { name: "Reset" }),
    );
    expect(api.resetPlaybook).toHaveBeenCalledWith("files");
    expect(screen.getByRole("status")).toHaveTextContent("My files is back to the built-in one.");
    expect(card("Files").getByText("Built in")).toBeVisible();
  });

  it("focuses the editor on open and guards unsaved edits on switch, Cancel, and Escape", async () => {
    expect(EDITOR_NOTE).not.toMatch(/playbooks\/<id>\.toml/i);
    api.getPlaybooks.mockResolvedValue(page([FILES, COPY]));
    render(<Playbooks />);
    await screen.findByRole("list", { name: "All playbooks" });

    await userEvent.click(card("Files").getByRole("button", { name: "View / Edit" }));
    const box = screen.getByLabelText("Playbook TOML");
    expect(box).toHaveFocus();

    await userEvent.type(box, "# unsaved");
    await userEvent.click(card("Files (copy)").getByRole("button", { name: "Edit" }));
    const ask = screen.getByRole("group", { name: "Discard changes?" });
    expect(box).toHaveValue(`${FILES.text}# unsaved`);

    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("group", { name: "Discard changes?" })).toBeNull();
    expect(screen.getByLabelText("Playbook TOML")).toHaveValue(`${FILES.text}# unsaved`);

    await userEvent.keyboard("{Escape}");
    expect(screen.getByRole("group", { name: "Discard changes?" })).toBeVisible();
    await userEvent.click(within(screen.getByRole("group", { name: "Discard changes?" })).getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form")).toBeNull();
  });
});

const TIDY: PlaybookDraft = {
  name: "Tidy downloads",
  text: 'id = "tidy-downloads"\nname = "Tidy downloads"\n',
  problem: null,
};
const QUESTION = "What should this playbook help with?";

/** A draft call that answers only when the test says so. */
function waitingDraft() {
  let resolve!: (draft: PlaybookDraft) => void;
  let reject!: (err: unknown) => void;
  api.draftPlaybook.mockImplementationOnce(
    () =>
      new Promise((ok, no) => {
        resolve = ok;
        reject = no;
      }),
  );
  return { resolve: (d: PlaybookDraft) => act(async () => resolve(d)), reject: (e: unknown) => act(async () => reject(e)) };
}

async function describeNew(words: string) {
  await userEvent.click(await screen.findByRole("button", { name: "New playbook" }));
  await userEvent.type(screen.getByLabelText(QUESTION), words);
}

describe("New playbook", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getPlaybooks.mockResolvedValue(page([FILES]));
    api.cancelPlaybookDraft.mockResolvedValue();
  });

  it("asks one question, shows the wait, and opens the draft in the editor unsaved until Save", async () => {
    const reply = waitingDraft();
    api.savePlaybook.mockResolvedValue(["Tidy downloads", page([FILES])]);
    render(<Playbooks />);
    await userEvent.click(await screen.findByRole("button", { name: "New playbook" }));
    const box = screen.getByLabelText(QUESTION);
    expect(box).toHaveFocus();
    expect(screen.getByRole("button", { name: "Write a draft" })).toBeDisabled();

    await userEvent.type(box, " Tidy my Downloads {Enter}");
    expect(api.draftPlaybook).toHaveBeenCalledExactlyOnceWith(expect.any(String), "Tidy my Downloads");
    expect(screen.getByRole("status")).toHaveTextContent("Nyx Agent is writing your playbook…");
    expect(screen.getByRole("progressbar", { name: "Writing your playbook" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel draft" })).toHaveFocus();
    await screen.findByRole("list", { name: "All playbooks" });
    expect(card("Files").getByRole("button", { name: "View / Edit" })).toBeDisabled();

    await reply.resolve(TIDY);
    const editor = within(screen.getByRole("form", { name: "New playbook: Tidy downloads" }));
    expect(editor.getByLabelText("Playbook TOML")).toHaveValue(TIDY.text);
    expect(editor.getByLabelText("Playbook TOML")).toHaveFocus();
    expect(editor.getByText(NEW_DRAFT_NOTE)).toBeVisible();
    expect(screen.queryByLabelText(QUESTION)).toBeNull();
    expect(api.savePlaybook).not.toHaveBeenCalled();

    await userEvent.click(editor.getByRole("button", { name: "Save" }));
    expect(api.savePlaybook).toHaveBeenCalledExactlyOnceWith(TIDY.text);
    expect(screen.queryByRole("form")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Saved playbook Tidy downloads.");
    await userEvent.click(screen.getByRole("button", { name: "New playbook" }));
    expect(screen.getByLabelText(QUESTION)).toHaveValue("");
  });

  it("Cancel stops the draft, drops its late reply and keeps the description", async () => {
    const reply = waitingDraft();
    render(<Playbooks />);
    await describeNew("Tidy my Downloads{Enter}");
    const id = api.draftPlaybook.mock.calls[0][0];

    await userEvent.click(screen.getByRole("button", { name: "Cancel draft" }));
    expect(api.cancelPlaybookDraft).toHaveBeenCalledExactlyOnceWith(id);
    expect(screen.queryByRole("progressbar")).toBeNull();
    await reply.resolve(TIDY);
    expect(screen.queryByLabelText("Playbook TOML")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByLabelText(QUESTION)).toHaveValue("Tidy my Downloads");

    // A second draft is its own request, and the first one's end can't touch it.
    const second = waitingDraft();
    await userEvent.click(screen.getByRole("button", { name: "Write a draft" }));
    expect(api.draftPlaybook.mock.calls[1][0]).not.toBe(id);
    await userEvent.keyboard("{Escape}");
    expect(api.cancelPlaybookDraft).toHaveBeenCalledTimes(2);
    await second.reject("The draft was cancelled.");
    expect(screen.queryByRole("alert")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("form")).toBeNull();
    expect(screen.getByRole("button", { name: "New playbook" })).toHaveFocus();
    expect(api.savePlaybook).not.toHaveBeenCalled();
  });

  it("opens a draft that can't be saved with the reason, and keeps it open when Save refuses", async () => {
    const problem = 'step "Clear it" is a hard-class action (Delete) and must be marked risky';
    api.draftPlaybook.mockResolvedValue({ ...TIDY, problem });
    api.savePlaybook.mockRejectedValueOnce("Not saved: the `backup` line is missing. Add it and save again");
    render(<Playbooks />);
    await describeNew("Tidy my Downloads");
    await userEvent.click(screen.getByRole("button", { name: "Write a draft" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(`This draft can't be saved yet: ${problem}`);
    const box = screen.getByLabelText("Playbook TOML");
    await userEvent.type(box, "# mine");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("alert")).toHaveTextContent(
      /^Not saved: the `backup` line is missing\. Add it and save again$/,
    );
    expect(screen.getByLabelText("Playbook TOML")).toHaveValue(`${TIDY.text}# mine`);
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
  });

  it("says why no draft came and lets you try again", async () => {
    api.draftPlaybook.mockRejectedValueOnce("Couldn't draft the playbook: no model can answer now");
    render(<Playbooks />);
    await describeNew("Tidy my Downloads{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't draft the playbook: no model can answer now");
    expect(screen.getByLabelText(QUESTION)).toHaveValue("Tidy my Downloads");
    expect(screen.getByRole("button", { name: "Write a draft" })).toBeEnabled();
  });

  it("guards unsaved edits before starting a new one, and leaving the page stops a draft", async () => {
    waitingDraft();
    const { unmount } = render(<Playbooks />);
    await screen.findByRole("list", { name: "All playbooks" });
    await userEvent.click(card("Files").getByRole("button", { name: "View / Edit" }));
    await userEvent.type(screen.getByLabelText("Playbook TOML"), "# unsaved");
    await userEvent.click(screen.getByRole("button", { name: "New playbook" }));
    expect(screen.queryByLabelText(QUESTION)).toBeNull();
    await userEvent.click(
      within(screen.getByRole("group", { name: "Discard changes?" })).getByRole("button", { name: "Discard" }),
    );
    expect(screen.queryByLabelText("Playbook TOML")).toBeNull();

    await userEvent.type(screen.getByLabelText(QUESTION), "Tidy{Enter}");
    unmount();
    expect(api.cancelPlaybookDraft).toHaveBeenCalledExactlyOnceWith(api.draftPlaybook.mock.calls[0][0]);
  });
});
