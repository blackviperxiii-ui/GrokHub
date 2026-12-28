import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaybookPage, PlaybookRow } from "./api";

const api = vi.hoisted(() => ({
  getPlaybooks: vi.fn<() => Promise<PlaybookPage>>(),
  savePlaybook: vi.fn<(text: string) => Promise<[string, PlaybookPage]>>(),
  duplicatePlaybook: vi.fn<(id: string) => Promise<[string, PlaybookPage]>>(),
  resetPlaybook: vi.fn<(id: string) => Promise<PlaybookPage>>(),
}));

vi.mock("./api", () => api);

import { EDITOR_NOTE, Playbooks, PLAYBOOKS_NOTE } from "./Playbooks";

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
