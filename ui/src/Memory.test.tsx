import { notifyPersonalChange } from "./features/memory/personalChanges";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MemoryFiles, MemoryHit, MemoryNotes, MemoryRow, ReflectResult } from "./api";

const win = vi.hoisted(() => ({
  onCloseRequested: vi.fn(),
  close: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => win }));

const api = vi.hoisted(() => ({
  getMemory: vi.fn<() => Promise<MemoryNotes>>(),
  getMemoryFiles: vi.fn<() => Promise<MemoryFiles>>(),
  saveMemory: vi.fn<
    (
      global: boolean,
      text: string,
      base: string,
    ) => Promise<{ notes: MemoryNotes; redacted: boolean }>
  >(),
  saveMemoryFile: vi.fn<
    (
      name: string,
      text: string,
      base: string,
    ) => Promise<{ files: MemoryFiles; redacted: boolean }>
  >(),
  restoreMemoryFile: vi.fn<(name: string) => Promise<MemoryFiles>>(),
  reflectMemory: vi.fn<(conversationId?: string) => Promise<ReflectResult>>(),
  tidyMemoryLedger: vi.fn<() => Promise<MemoryFiles>>(),
  applyMemoryRawTidy: vi.fn<() => Promise<MemoryFiles>>(),
  dismissMemoryRawTidy: vi.fn<() => Promise<MemoryFiles>>(),
  addMemory: vi.fn<
    (text: string, global: boolean) => Promise<{ status: string; notes: MemoryNotes }>
  >(),
  searchMemory: vi.fn<(query: string) => Promise<MemoryHit[]>>(),
  editMemoryRow: vi.fn<(id: string, text: string) => Promise<MemoryNotes>>(),
  forgetMemoryRow: vi.fn<(id: string) => Promise<MemoryNotes>>(),
  undoForgetMemoryRow: vi.fn<(id: string) => Promise<MemoryNotes>>(),
  approveMemoryRow: vi.fn<(id: string) => Promise<MemoryNotes>>(),
  undoProfileCleanup: vi.fn<() => Promise<MemoryNotes>>(),
  cleanupRawChatNoise: vi.fn<
    () => Promise<{ cleaned: number; locked: number; message: string; notes: MemoryNotes }>
  >(),
  undoRawChatNoise: vi.fn<() => Promise<MemoryNotes>>(),
  setMemoryWrites: vi.fn<(on: boolean) => Promise<MemoryNotes>>(),
  pauseMemoryRow: vi.fn<(id: string, paused: boolean) => Promise<MemoryNotes>>(),
  pinMemoryRow: vi.fn<(id: string, pinned: boolean) => Promise<MemoryNotes>>(),
  rollbackSoulMemory: vi.fn<() => Promise<MemoryFiles>>(),
  addPersonalFact: vi.fn<(text: string, group: string) => Promise<MemoryNotes>>(),
  exportPersonal: vi.fn<() => Promise<string>>(),
  exportMemoryWiki: vi.fn<() => Promise<string>>(),
  wipePersonal:
    vi.fn<() => Promise<{ removed: number; locked: number; notes: MemoryNotes }>>(),
  onMemoryDocsChanged: vi.fn<(handler: () => void) => Promise<() => void>>(),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("./features/personal-locations/api", () => ({
  getPersonalLocations: vi.fn(async () => ({ activeId: null, locations: [] })),
  searchPersonalLocations: vi.fn(async () => []),
  addPersonalLocation: vi.fn(),
  setActivePersonalLocation: vi.fn(),
  removePersonalLocation: vi.fn(),
}));

vi.mock("./api", () => ({
  ...api,
  PERSONAL_ADD_GROUPS: [
    ["about", "About you"],
    ["likes", "What you like"],
    ["routines", "Your routines"],
    ["needs", "What you need"],
    ["thinking", "How you like things done"],
  ],
}));

// The map draws from the memory store's links; MemoryMap.test.tsx covers it.
vi.mock("./MemoryMap", () => ({
  MemoryMap: ({ rows, onKeep }: { rows: { id: string }[]; onKeep: (keep: string, drop: string) => void }) => (
    <div>
      Map of {rows.length} lines
      <button type="button" onClick={() => onKeep("mem-dog", "mem-lunch")}>
        Keep the dog line
      </button>
    </div>
  ),
}));

import { Memory, rowMeta } from "./Memory";
import { CloseDirtyPrompt } from "./features/unsaved/CloseDirtyPrompt";
import {
  EDITOR_CLOSE_ASK,
  EDITOR_CLOSE_CANCEL,
  EDITOR_CLOSE_DISCARD,
  EDITOR_CLOSE_SAVE,
  editorDirtyPath,
  isEditorDirty,
  resetEditorDirtyForTests,
} from "./features/unsaved/editorDirty";

function memFiles(over: Partial<MemoryFiles> = {}): MemoryFiles {
  return {
    soul: "Be brief.\n",
    user: "- Likes tea\n",
    memory: "- 2026-11-01: spare key\n",
    soulPath: "/cfg/memory/SOUL.md",
    userPath: "/cfg/memory/USER.md",
    memoryPath: "/cfg/memory/MEMORY.md",
    soulPrev: true,
    userPrev: false,
    memoryPrev: true,
    rawLines: [],
    rawTidyDone: true,
    ...over,
  };
}

function notes(over: Partial<MemoryNotes> = {}): MemoryNotes {
  return {
    global: "I like short answers\n",
    workspace: "the build needs node 22\n",
    globalPath: "/cfg/memory/MEMORY.md",
    workspacePath: "/ws/MEMORY.md",
    amr: false,
    writesOn: true,
    rows: [],
    cleanup: null,
    ...over,
  };
}

const LUNCH = {
  id: "mem-lunch",
  text: "Lunch is at noon on Friday",
  source: "you said it in chat (turn 2)",
  updated: "2026-10-07T00:00:00Z",
  proposed: true,
  paused: false,
  group: "About you",
  corrects: "Lunch is at noon on Monday",
  category: "about",
  aliases: [],
};

const DOG = {
  id: "mem-dog",
  text: "Has a dog called Biscuit",
  source: "you wrote it",
  updated: "2026-11-01T00:00:00Z",
  proposed: false,
  paused: false,
  group: "About you",
  corrects: "",
  category: "about",
  aliases: [],
};

const NIGHTS = {
  id: "mem-nights",
  text: "Plays after the kids are in bed",
  source: "you said it in chat",
  updated: "2026-11-02T00:00:00Z",
  proposed: false,
  paused: true,
  group: "Your routines",
  corrects: "",
  category: "habits",
  aliases: [],
};

/** About you after the cleanup: one games fact, one hardware fact and the
 * five lines said in chat. */
const fact = (id: string, text: string, category: string, aliases: string[] = []) => ({
  id,
  text,
  source: "you said it in chat",
  updated: "2026-12-01T00:00:00Z",
  proposed: false,
  paused: false,
  group: category === "about" ? "About you" : "What you like",
  corrects: "",
  category,
  aliases,
});

const MIGRATED = [
  fact("f-wow", "Plays World of Warcraft", "games", ["wow"]),
  fact("f-gpu", "Has an RTX 4080", "hardware", ["gpu"]),
  fact("f-tea", "Drinks green tea", "about"),
  fact("f-dog", "Has a dog called Biscuit", "about"),
  fact("f-run", "Runs on Sundays", "about"),
  fact("f-bed", "Plays after the kids are in bed", "about"),
  fact("f-jazz", "Likes jazz while coding", "about"),
];

const GENERATED_USER_MD =
  "Generated from About you. Change a fact on Personal; edits here are replaced.\n\n# User\n\n## Games\n\n- Plays World of Warcraft\n";

describe("Memory", () => {
  let closeHandler: ((event: { preventDefault: () => void }) => void | Promise<void>) | null = null;

  beforeEach(() => {
    resetEditorDirtyForTests();
    closeHandler = null;
    for (const fn of Object.values(api)) fn.mockReset();
    api.getMemoryFiles.mockResolvedValue(memFiles());
    api.onMemoryDocsChanged.mockResolvedValue(vi.fn());
    win.close.mockReset().mockResolvedValue(undefined);
    win.onCloseRequested.mockReset().mockImplementation(async (handler) => {
      closeHandler = handler;
      return vi.fn();
    });
  });

  afterEach(() => {
    resetEditorDirtyForTests();
  });

  it("shows the Locations section on Personal", async () => {
    api.getMemory.mockResolvedValue(notes());
    render(<Memory />);
    expect(await screen.findByRole("region", { name: "Locations" })).toBeInTheDocument();
  });

  it("links from desktop Personal to the Growth timeline", async () => {
    const desktop = window as Window & { __TAURI_INTERNALS__?: object };
    desktop.__TAURI_INTERNALS__ = {};
    const onOpenGrowth = vi.fn();
    api.getMemory.mockResolvedValue(notes());
    try {
      render(<Memory onOpenGrowth={onOpenGrowth} />);
      await userEvent.click(await screen.findByRole("button", { name: "What Nyx Learned & Growth" }));
      expect(onOpenGrowth).toHaveBeenCalledOnce();
    } finally {
      delete desktop.__TAURI_INTERNALS__;
    }
  });

  it("focuses the SOUL tab on each explicit navigation without resetting a selected tab otherwise", async () => {
    api.getMemory.mockResolvedValue(notes());
    const { rerender } = render(<Memory soulFocus={{ n: 1 }} />);
    const soul = await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" });
    expect(soul).toHaveAttribute("aria-selected", "true");
    expect(soul).toHaveFocus();
    const manual = screen.getByRole("tab", { name: "Manual notes (MEMORY.md)" });
    await userEvent.click(manual);
    rerender(<Memory soulFocus={{ n: 1 }} />);
    expect(manual).toHaveAttribute("aria-selected", "true");
    rerender(<Memory soulFocus={{ n: 2 }} />);
    expect(soul).toHaveAttribute("aria-selected", "true");
    expect(soul).toHaveFocus();
  });

  it("rowMeta leaves the date out when a row has none", () => {
    expect(rowMeta({ ...DOG, updated: undefined } as unknown as MemoryRow)).toBe("you wrote it");
    expect(rowMeta(DOG as MemoryRow)).toBe("you wrote it · 2026-11-01");
  });

  it("shows SOUL USER MEMORY tabs with Reflect and Restore", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.reflectMemory.mockResolvedValue({
      status: "Reflect: nothing new",
      diff: "",
      files: memFiles(),
    });
    render(<Memory />);
    expect(await screen.findByRole("tab", { name: "Manual notes (MEMORY.md)" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "About you (USER.md)" })).toBeInTheDocument();
    const fileTabs = screen.getByRole("tablist", { name: "Memory file tabs" });
    expect(within(fileTabs).queryByRole("button", { name: "Review chats for memories" })).toBeNull();
    expect(screen.getByRole("button", { name: "Review chats for memories" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore previous copy" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Move Pulse history out of notes" })).toBeEnabled();
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue("- 2026-11-01: spare key\n");
    const memoryTab = screen.getByRole("tab", { name: "Manual notes (MEMORY.md)" });
    memoryTab.focus();
    await userEvent.keyboard("{Home}");
    expect(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" })).toHaveFocus();
    expect(screen.getByLabelText("SOUL.md")).toHaveValue("Be brief.\n");
    await userEvent.keyboard("{End}");
    expect(screen.getByRole("tab", { name: "Manual notes (MEMORY.md)" })).toHaveAttribute("aria-selected", "true");
    await userEvent.click(screen.getByRole("button", { name: "Review chats for memories" }));
    expect(api.reflectMemory).toHaveBeenCalled();
    expect(await screen.findByText("Reflect: nothing new")).toBeInTheDocument();
  });

  it("shows both files with their paths", async () => {
    api.getMemory.mockResolvedValue(notes());
    render(<Memory />);
    expect(await screen.findByLabelText("Project notes")).toHaveValue("the build needs node 22\n");
    expect(screen.getByLabelText("Global notes")).toHaveValue("I like short answers\n");
    expect(screen.getByText("/ws/MEMORY.md")).toBeInTheDocument();
    expect(screen.getAllByText("/cfg/memory/MEMORY.md").length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Save project notes" })).toBeDisabled();
    expect(screen.queryByText(/Nyx recalls saved details/)).toBeNull();
  });

  it("saves an edit and says when a secret was redacted", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.saveMemory.mockResolvedValue({
      notes: notes({ workspace: "token [redacted]\n" }),
      redacted: true,
    });
    render(<Memory />);
    const box = await screen.findByLabelText("Project notes");
    await userEvent.clear(box);
    await userEvent.type(box, "token sk-abcdefghijklmnopqrstuv");
    await userEvent.click(screen.getByRole("button", { name: "Save project notes" }));

    expect(api.saveMemory).toHaveBeenCalledWith(
      false,
      "token sk-abcdefghijklmnopqrstuv",
      "the build needs node 22\n",
    );
    expect(await screen.findByText("Saved. A secret was replaced with [redacted].")).toBeInTheDocument();
    expect(box).toHaveValue("token [redacted]\n");
  });

  it("a rejected notes save keeps the draft and offers Keep mine and Load the file", async () => {
    api.getMemory
      .mockResolvedValueOnce(notes())
      .mockResolvedValueOnce(notes({ global: "I like short answers\nadded from chat\n" }));
    api.saveMemory
      .mockRejectedValueOnce("This file changed since you opened it, maybe from chat.")
      .mockResolvedValueOnce({
        notes: notes({ global: "I like short answers\nmine" }),
        redacted: false,
      });
    render(<Memory />);
    const box = await screen.findByLabelText("Global notes");
    await userEvent.type(box, "mine");
    await userEvent.click(screen.getByRole("button", { name: "Save global notes" }));

    expect(api.saveMemory).toHaveBeenCalledWith(
      true,
      "I like short answers\nmine",
      "I like short answers\n",
    );
    expect(
      await screen.findByText("This file changed since you opened it, maybe from chat."),
    ).toBeInTheDocument();
    expect(box).toHaveValue("I like short answers\nmine");

    const prompt = screen.getByRole("group", { name: "Save failed for Global notes" });
    await userEvent.click(within(prompt).getByRole("button", { name: "Keep mine" }));
    expect(screen.queryByRole("group", { name: "Save failed for Global notes" })).toBeNull();
    expect(box).toHaveValue("I like short answers\nmine");
    expect(screen.getByRole("button", { name: "Save global notes" })).toBeEnabled();

    await userEvent.click(screen.getByRole("button", { name: "Save global notes" }));
    expect(api.saveMemory).toHaveBeenLastCalledWith(
      true,
      "I like short answers\nmine",
      "I like short answers\nadded from chat\n",
    );
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
  });

  it("Load the file on a rejected notes save replaces the draft with the file on disk", async () => {
    api.getMemory
      .mockResolvedValueOnce(notes())
      .mockResolvedValueOnce(notes({ workspace: "the build needs node 22\nfrom disk\n" }));
    api.saveMemory.mockRejectedValueOnce("Project notes changed on disk.");
    render(<Memory />);
    const box = await screen.findByLabelText("Project notes");
    await userEvent.type(box, "local draft");
    await userEvent.click(screen.getByRole("button", { name: "Save project notes" }));

    expect(await screen.findByText("Project notes changed on disk.")).toBeInTheDocument();
    expect(box).toHaveValue("the build needs node 22\nlocal draft");
    const prompt = screen.getByRole("group", { name: "Save failed for Project notes" });
    await userEvent.click(within(prompt).getByRole("button", { name: "Load the file" }));
    expect(box).toHaveValue("the build needs node 22\nfrom disk\n");
    expect(screen.getByRole("button", { name: "Save project notes" })).toBeDisabled();
    expect(isEditorDirty()).toBe(false);
  });

  it("keeps unsaved edits per file tab across clicks, arrow keys, and Remove/Keep raw lines", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.getMemoryFiles.mockResolvedValue(
      memFiles({ rawTidyDone: false, rawLines: ["old chat line"] }),
    );
    api.applyMemoryRawTidy.mockResolvedValue(
      memFiles({ memory: "- 2026-11-01: spare key\n", rawTidyDone: true, rawLines: [] }),
    );
    api.dismissMemoryRawTidy.mockResolvedValue(
      memFiles({ rawTidyDone: true, rawLines: ["old chat line"] }),
    );
    render(<Memory />);
    const memBox = await screen.findByLabelText("MEMORY.md");
    await userEvent.type(memBox, "my note");
    expect(memBox).toHaveValue("- 2026-11-01: spare key\nmy note");

    // Click to SOUL.md, edit it, then move back with keyboard keys.
    const soulTab = screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" });
    await userEvent.click(soulTab);
    const soulBox = screen.getByLabelText("SOUL.md");
    expect(soulBox).toHaveValue("Be brief.\n");
    await userEvent.type(soulBox, "Use bullet points.");
    expect(soulBox).toHaveValue("Be brief.\nUse bullet points.");

    soulTab.focus();
    await userEvent.keyboard("{ArrowRight}{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Manual notes (MEMORY.md)" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue("- 2026-11-01: spare key\nmy note");
    expect(screen.getByRole("button", { name: "Save MEMORY.md" })).toBeEnabled();

    // Remove raw chat lines does not drop unsaved drafts on MEMORY.md or SOUL.md.
    await userEvent.click(screen.getByRole("button", { name: "Remove them" }));
    expect(
      await screen.findByText("Removed old chat lines. MEMORY.md.prev keeps a copy."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue("- 2026-11-01: spare key\nmy note");

    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByLabelText("SOUL.md")).toHaveValue("Be brief.\nUse bullet points.");
    expect(screen.getByRole("button", { name: "Save SOUL.md" })).toBeEnabled();
  });

  it("Keep them on raw chat lines preserves unsaved tab drafts", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.getMemoryFiles.mockResolvedValue(
      memFiles({ rawTidyDone: false, rawLines: ["old chat line"] }),
    );
    api.dismissMemoryRawTidy.mockResolvedValue(
      memFiles({ rawTidyDone: true, rawLines: ["old chat line"] }),
    );
    render(<Memory />);
    await userEvent.type(await screen.findByLabelText("MEMORY.md"), "keep this draft");
    await userEvent.click(screen.getByRole("button", { name: "Keep them" }));
    expect(await screen.findByText("Kept the old chat lines.")).toBeInTheDocument();
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue(
      "- 2026-11-01: spare key\nkeep this draft",
    );
  });

  it("a rejected file tab save keeps the draft and offers Keep mine and Load the file", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.getMemoryFiles
      .mockResolvedValueOnce(memFiles())
      .mockResolvedValueOnce(memFiles({ soul: "Be brief.\nupdated on disk\n" }))
      .mockResolvedValueOnce(memFiles({ soul: "Be brief.\nloaded copy\n" }));
    api.saveMemoryFile
      .mockRejectedValueOnce("SOUL.md changed since you opened it.")
      .mockResolvedValueOnce({
        files: memFiles({ soul: "Be brief.\nmine" }),
        redacted: false,
      })
      .mockRejectedValueOnce("Disk write failed.");

    render(<Memory />);
    await userEvent.click(await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    const soulBox = screen.getByLabelText("SOUL.md");
    await userEvent.type(soulBox, "mine");
    await userEvent.click(screen.getByRole("button", { name: "Save SOUL.md" }));

    expect(api.saveMemoryFile).toHaveBeenCalledWith("SOUL.md", "Be brief.\nmine", "Be brief.\n");
    expect(await screen.findByText("SOUL.md changed since you opened it.")).toBeInTheDocument();
    expect(soulBox).toHaveValue("Be brief.\nmine");

    const prompt = screen.getByRole("group", { name: "Save failed for SOUL.md" });
    await userEvent.click(within(prompt).getByRole("button", { name: "Keep mine" }));
    expect(soulBox).toHaveValue("Be brief.\nmine");
    await userEvent.click(screen.getByRole("button", { name: "Save SOUL.md" }));
    expect(api.saveMemoryFile).toHaveBeenLastCalledWith(
      "SOUL.md",
      "Be brief.\nmine",
      "Be brief.\nupdated on disk\n",
    );
    expect(await screen.findByText("Saved.")).toBeInTheDocument();

    // A second rejected save followed by Load the file replaces the draft with the disk copy.
    await userEvent.type(soulBox, "another edit");
    await userEvent.click(screen.getByRole("button", { name: "Save SOUL.md" }));
    expect(await screen.findByText("Disk write failed.")).toBeInTheDocument();
    expect(soulBox).toHaveValue("Be brief.\nmineanother edit");
    await userEvent.click(
      within(screen.getByRole("group", { name: "Save failed for SOUL.md" })).getByRole("button", {
        name: "Load the file",
      }),
    );
    expect(soulBox).toHaveValue("Be brief.\nloaded copy\n");
    expect(screen.getByRole("button", { name: "Save SOUL.md" })).toBeDisabled();
  });

  it("registers dirty memory edits with editorDirty and integrates with CloseDirtyPrompt Save/Discard/Cancel", async () => {
    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      api.getMemory.mockResolvedValue(notes());
      api.saveMemoryFile.mockResolvedValue({
        files: memFiles({ soul: "Be brief.\nsaved on close" }),
        redacted: false,
      });
      api.saveMemory.mockResolvedValue({
        notes: notes({ global: "I like short answers\nsaved note" }),
        redacted: false,
      });
      render(
        <>
          <Memory />
          <CloseDirtyPrompt />
        </>,
      );
      await waitFor(() => expect(closeHandler).not.toBeNull());

      await userEvent.click(await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
      await userEvent.type(screen.getByLabelText("SOUL.md"), "saved on close");
      await userEvent.type(screen.getByLabelText("Global notes"), "saved note");
      await waitFor(() => expect(isEditorDirty()).toBe(true));
      expect(editorDirtyPath()).toBe("SOUL.md, Global notes");

      // Cancel keeps edits open and does not close the window.
      await act(async () => {
        await closeHandler?.({ preventDefault: vi.fn() });
      });
      const dialog = screen.getByRole("alertdialog", { name: EDITOR_CLOSE_ASK });
      expect(dialog).toHaveTextContent("SOUL.md, Global notes has edits that aren't saved.");
      await userEvent.click(within(dialog).getByRole("button", { name: EDITOR_CLOSE_CANCEL }));
      expect(screen.queryByRole("alertdialog", { name: EDITOR_CLOSE_ASK })).toBeNull();
      expect(win.close).not.toHaveBeenCalled();

      // Save persists all dirty editors, clears dirty state, and closes.
      await act(async () => {
        await closeHandler?.({ preventDefault: vi.fn() });
      });
      await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
      await waitFor(() => expect(win.close).toHaveBeenCalledTimes(1));
      expect(api.saveMemoryFile).toHaveBeenCalledWith(
        "SOUL.md",
        "Be brief.\nsaved on close",
        "Be brief.\n",
      );
      expect(api.saveMemory).toHaveBeenCalledWith(
        true,
        "I like short answers\nsaved note",
        "I like short answers\n",
      );
      expect(isEditorDirty()).toBe(false);

      // Edit again and Discard reverts the draft, clears dirty state, and closes.
      await userEvent.type(screen.getByLabelText("SOUL.md"), "discard me");
      await waitFor(() => expect(editorDirtyPath()).toBe("SOUL.md"));
      await act(async () => {
        await closeHandler?.({ preventDefault: vi.fn() });
      });
      await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_DISCARD }));
      await waitFor(() => expect(win.close).toHaveBeenCalledTimes(2));
      expect(screen.getByLabelText("SOUL.md")).toHaveValue("Be brief.\nsaved on close");
      expect(isEditorDirty()).toBe(false);

      // A failed Save from CloseDirtyPrompt keeps the edits and does not close.
      api.saveMemoryFile.mockRejectedValueOnce("Cannot write SOUL.md.");
      await userEvent.type(screen.getByLabelText("SOUL.md"), "unsaved after fail");
      await waitFor(() => expect(editorDirtyPath()).toBe("SOUL.md"));
      await act(async () => {
        await closeHandler?.({ preventDefault: vi.fn() });
      });
      await userEvent.click(screen.getByRole("button", { name: EDITOR_CLOSE_SAVE }));
      expect(await screen.findByText("Cannot write SOUL.md.")).toBeInTheDocument();
      expect(win.close).toHaveBeenCalledTimes(2);
      expect(isEditorDirty()).toBe(true);
      expect(screen.getByLabelText("SOUL.md")).toHaveValue(
        "Be brief.\nsaved on closeunsaved after fail",
      );
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("Remember adds a global note and shows the status", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.addMemory.mockResolvedValue({
      status: "Remembered in global MEMORY.md",
      notes: notes({ global: "I like short answers\ndeploys on fridays\n" }),
    });
    render(<Memory />);
    await userEvent.type(await screen.findByLabelText("New note"), " deploys on fridays ");
    await userEvent.click(screen.getByRole("switch", { name: "Global" }));
    await userEvent.click(screen.getByRole("button", { name: "Remember" }));

    expect(api.addMemory).toHaveBeenCalledWith("deploys on fridays", true);
    expect(await screen.findByText("Remembered in global MEMORY.md.")).toBeInTheDocument();
    expect(screen.getByLabelText("Global notes")).toHaveValue(
      "I like short answers\ndeploys on fridays\n",
    );
    expect(screen.getByLabelText("New note")).toHaveValue("");
  });

  it("Remember status stays distinct from the saved-details explanation", async () => {
    api.getMemory.mockResolvedValue(notes({ amr: true }));
    api.addMemory.mockResolvedValue({
      status: "Remembered in workspace MEMORY.md",
      notes: notes({ amr: true, workspace: "the smoke test likes kumquats\n" }),
    });
    render(<Memory />);
    expect(await screen.findByText(/Nyx recalls saved details from your Personal cards/)).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("New note"), "the smoke test likes kumquats");
    await userEvent.click(screen.getByRole("button", { name: "Remember" }));
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Remembered in workspace MEMORY.md.",
    );
  });

  it("Remember keeps an unsaved edit in the other editor", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.addMemory.mockResolvedValue({
      status: "Remembered in global MEMORY.md",
      notes: notes({ global: "I like short answers\nnew\n" }),
    });
    render(<Memory />);
    const project = await screen.findByLabelText("Project notes");
    await userEvent.type(project, "half typed");
    await userEvent.type(screen.getByLabelText("New note"), "new");
    await userEvent.click(screen.getByRole("switch", { name: "Global" }));
    await userEvent.click(screen.getByRole("button", { name: "Remember" }));

    await waitFor(() =>
      expect(screen.getByLabelText("Global notes")).toHaveValue("I like short answers\nnew\n"),
    );
    expect(project).toHaveValue("the build needs node 22\nhalf typed");
    expect(screen.getByRole("button", { name: "Save project notes" })).toBeEnabled();
  });

  it("Save is off while a save is in flight", async () => {
    api.getMemory.mockResolvedValue(notes());
    let finish: () => void = () => {};
    api.saveMemory.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({ notes: notes({ workspace: "edited\n" }), redacted: false });
        }),
    );
    render(<Memory />);
    const box = await screen.findByLabelText("Project notes");
    await userEvent.clear(box);
    await userEvent.type(box, "edited");
    await userEvent.click(screen.getByRole("button", { name: "Save project notes" }));
    expect(screen.getByRole("button", { name: "Save project notes" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Save project notes" }));
    expect(api.saveMemory).toHaveBeenCalledTimes(1);

    finish();
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
    expect(box).toHaveValue("edited\n");
  });

  it("search lists hits by scope and says when nothing matches", async () => {
    api.getMemory.mockResolvedValue(notes({ amr: true }));
    api.searchMemory
      .mockResolvedValueOnce([{ scope: "workspace", body: "the build needs node 22" }])
      .mockResolvedValueOnce([]);
    render(<Memory />);
    expect(await screen.findByText(/Nyx recalls saved details from your Personal cards/)).toBeInTheDocument();

    await userEvent.type(screen.getByLabelText("Search memory"), "node{Enter}");
    expect(api.searchMemory).toHaveBeenCalledWith("node");
    const results = await screen.findByRole("list", { name: "Search results" });
    expect(results).toHaveTextContent("workspace");
    expect(results).toHaveTextContent("the build needs node 22");

    await userEvent.clear(screen.getByLabelText("Search memory"));
    await userEvent.type(screen.getByLabelText("Search memory"), "python{Enter}");
    expect(await screen.findByText("Nothing matches.")).toBeInTheDocument();
  });

  it("does not display a late recall result after the query is changed", async () => {
    let finish!: (hits: MemoryHit[]) => void;
    api.searchMemory.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    api.getMemory.mockResolvedValue(notes({ amr: true }));
    render(<Memory />);
    const input = await screen.findByLabelText("Search memory");
    await userEvent.type(input, "old{Enter}");
    await userEvent.clear(input);
    await userEvent.type(input, "new");
    await act(async () => finish([{ scope: "workspace", body: "old result" }]));
    expect(screen.queryByText("old result")).toBeNull();
  });

  it("refreshes after a Personal change without overwriting an unsaved note", async () => {
    api.getMemory
      .mockResolvedValueOnce(notes({ workspace: "old", rows: [] }))
      .mockResolvedValueOnce(notes({ workspace: "on disk", rows: [NIGHTS] }));
    render(<Memory />);
    const editor = await screen.findByLabelText("Project notes");
    await userEvent.clear(editor);
    await userEvent.type(editor, "unsaved");
    act(() => notifyPersonalChange());
    expect(await screen.findByText(NIGHTS.text)).toBeInTheDocument();
    expect(editor).toHaveValue("unsaved");
  });

  it("ignores an older cross-pane refresh that arrives after the latest one", async () => {
    let finish!: (notes: MemoryNotes) => void;
    api.getMemory
      .mockResolvedValueOnce(notes({ workspace: "initial" }))
      .mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce(notes({ workspace: "latest" }));
    render(<Memory />);
    const editor = await screen.findByLabelText("Project notes");
    act(() => notifyPersonalChange());
    act(() => notifyPersonalChange());
    await waitFor(() => expect(editor).toHaveValue("latest"));
    await act(async () => finish(notes({ workspace: "stale" })));
    expect(editor).toHaveValue("latest");
  });

  it("a load error is shown instead of the editors", async () => {
    api.getMemory.mockRejectedValue("notes.md is too large to edit here.");
    render(<Memory />);
    expect(await screen.findByText("notes.md is too large to edit here.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Project notes")).toBeNull();
  });

  it("a failed load offers Try again, which loads the page", async () => {
    api.getMemory
      .mockRejectedValueOnce("The memory store is busy.")
      .mockResolvedValueOnce(notes());
    render(<Memory />);
    expect(await screen.findByText("The memory store is busy.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(api.getMemory).toHaveBeenCalledTimes(2);
    expect(await screen.findByLabelText("Project notes")).toHaveValue("the build needs node 22\n");
    expect(screen.queryByText("The memory store is busy.")).toBeNull();
  });

  it("memory files that fail to load say so and Try again loads them", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.getMemoryFiles.mockReset();
    api.getMemoryFiles
      .mockRejectedValueOnce("MEMORY.md is locked.")
      .mockResolvedValueOnce(memFiles());
    render(<Memory />);
    expect(await screen.findByText("The memory files couldn't load.")).toBeInTheDocument();
    expect(screen.queryByText("Loading memory files…")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("MEMORY.md is locked.");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText("MEMORY.md")).toHaveValue("- 2026-11-01: spare key\n");
    expect(screen.queryByText("The memory files couldn't load.")).toBeNull();
    expect(api.getMemoryFiles).toHaveBeenCalledTimes(2);
  });

  it("a second Forget click while the first is in flight sends nothing", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    let finish: () => void = () => {};
    api.forgetMemoryRow.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = () => resolve(notes());
        }),
    );
    render(<Memory />);
    const forget = await screen.findByRole("button", { name: "Forget Has a dog called Biscuit" });
    await userEvent.click(forget);
    expect(forget).toBeDisabled();
    expect(screen.getByRole("button", { name: "Edit Has a dog called Biscuit" })).toBeDisabled();
    await userEvent.click(forget);
    expect(api.forgetMemoryRow).toHaveBeenCalledTimes(1);
    finish();
    expect(await screen.findByText("Forgotten.")).toBeInTheDocument();
  });

  it("Enter saves an edit, Escape cancels it, and an unchanged line can't be saved", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.editMemoryRow.mockResolvedValue(notes({ rows: [{ ...DOG, text: "Has two dogs" }] }));
    render(<Memory />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit Has a dog called Biscuit" }));
    const box = screen.getByLabelText("Edit text for Has a dog called Biscuit");
    expect(box).toHaveFocus();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByLabelText("Edit text for Has a dog called Biscuit")).toBeNull();
    expect(api.editMemoryRow).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Edit Has a dog called Biscuit" }));
    await userEvent.clear(screen.getByLabelText("Edit text for Has a dog called Biscuit"));
    await userEvent.keyboard("Has two dogs{Enter}");
    expect(api.editMemoryRow).toHaveBeenCalledWith("mem-dog", "Has two dogs");
    expect(await screen.findByText("Saved in your words.")).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "About you" })).toHaveTextContent("Has two dogs");
  });

  it("Restore asks before dropping unsaved tab edits and restores a clean tab at once", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.restoreMemoryFile.mockResolvedValue(memFiles({ memory: "- 2026-10-30: old key\n" }));
    render(<Memory />);
    const memBox = await screen.findByLabelText("MEMORY.md");
    await userEvent.type(memBox, "my note");

    await userEvent.click(screen.getByRole("button", { name: "Restore previous copy" }));
    const ask = screen.getByRole("group", { name: "Restore and drop your unsaved edits?" });
    expect(api.restoreMemoryFile).not.toHaveBeenCalled();
    await userEvent.click(within(ask).getByRole("button", { name: "Keep my edits" }));
    expect(screen.queryByRole("group", { name: "Restore and drop your unsaved edits?" })).toBeNull();
    expect(api.restoreMemoryFile).not.toHaveBeenCalled();
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue("- 2026-11-01: spare key\nmy note");

    await userEvent.click(screen.getByRole("button", { name: "Restore previous copy" }));
    await userEvent.click(
      within(screen.getByRole("group", { name: "Restore and drop your unsaved edits?" })).getByRole(
        "button",
        { name: "Restore" },
      ),
    );
    expect(api.restoreMemoryFile).toHaveBeenCalledWith("MEMORY.md");
    expect(
      await screen.findByText("Restored MEMORY.md to the copy from before its last change."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("MEMORY.md")).toHaveValue("- 2026-10-30: old key\n");

    // A clean tab restores without asking.
    api.restoreMemoryFile.mockResolvedValue(memFiles({ soul: "Be kind.\n" }));
    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    await userEvent.click(screen.getByRole("button", { name: "Restore previous copy" }));
    expect(screen.queryByRole("group", { name: "Restore and drop your unsaved edits?" })).toBeNull();
    expect(api.restoreMemoryFile).toHaveBeenLastCalledWith("SOUL.md");
    expect(
      await screen.findByText("Restored SOUL.md to the copy from before its last change."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("SOUL.md")).toHaveValue("Be kind.\n");
  });

  it("Enter during IME composition does not save a Personal card edit", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.editMemoryRow.mockResolvedValue(notes({ rows: [{ ...DOG, text: "Has two dogs" }] }));
    render(<Memory />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit Has a dog called Biscuit" }));
    const box = screen.getByLabelText("Edit text for Has a dog called Biscuit");
    await userEvent.clear(box);
    await userEvent.type(box, "Has two dogs");
    fireEvent.keyDown(box, { key: "Enter", isComposing: true });
    expect(api.editMemoryRow).not.toHaveBeenCalled();
    expect(box).toHaveValue("Has two dogs");
    fireEvent.keyDown(box, { key: "Enter" });
    expect(api.editMemoryRow).toHaveBeenCalledWith("mem-dog", "Has two dogs");
  });

  it("an unsaved card edit keeps the other Edit buttons off until it is saved or cancelled", async () => {
    api.getMemory.mockResolvedValue(
      notes({ rows: [DOG, { ...DOG, id: "mem-tea", text: "Drinks tea at night" }] }),
    );
    render(<Memory />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit Has a dog called Biscuit" }));
    const lunchEdit = screen.getByRole("button", { name: "Edit Drinks tea at night" });
    // Opening an edit without changes leaves the others usable.
    expect(lunchEdit).toBeEnabled();
    await userEvent.type(screen.getByLabelText("Edit text for Has a dog called Biscuit"), "!");
    expect(lunchEdit).toBeDisabled();
    await userEvent.click(lunchEdit);
    expect(screen.getByLabelText("Edit text for Has a dog called Biscuit")).toHaveValue(
      "Has a dog called Biscuit!",
    );
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("button", { name: "Edit Drinks tea at night" })).toBeEnabled();
  });

  it("an old guess says it is not used and takes Use it or Forget, with no waiting list", async () => {
    const learned = notes({ rows: [LUNCH] });
    api.getMemory.mockResolvedValue(learned);
    api.approveMemoryRow.mockResolvedValue(learned);
    api.forgetMemoryRow.mockResolvedValue(notes());
    api.setMemoryWrites.mockResolvedValue(notes({ writesOn: false, rows: [LUNCH] }));
    render(<Memory />);
    const list = await screen.findByRole("list", { name: "About you" });
    expect(list).toHaveTextContent("Lunch is at noon on Friday");
    expect(list).toHaveTextContent("A guess, not used · you said it in chat (turn 2) · 2026-10-07");
    expect(list).toHaveTextContent("Corrects: Lunch is at noon on Monday");
    expect(within(list).getByText("Guess")).toBeInTheDocument();
    expect(screen.queryByText(/Waiting for your OK/)).toBeNull();
    expect(screen.queryByText(/approval/i)).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Use it Lunch is at noon on Friday" }));
    expect(api.approveMemoryRow).toHaveBeenCalledWith("mem-lunch");
    expect(await screen.findByText("In use.")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("switch", { name: "Learn from chats" }));
    expect(api.setMemoryWrites).toHaveBeenCalledWith(false);
    expect(
      await screen.findByText("Personal memory writes are off. You can still pause or forget existing cards."),
    ).toBeInTheDocument();

    expect(screen.getByLabelText("Add something about you")).toBeDisabled();
    expect(screen.getByRole("button", { name: /^Add$/ })).toBeDisabled();
    expect(screen.getByLabelText("New note")).toBeEnabled();

    await userEvent.click(screen.getByRole("button", { name: "Forget Lunch is at noon on Friday" }));
    expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-lunch");
    expect(await screen.findByText("Forgotten.")).toBeInTheDocument();
  });

  it("the category column counts the cleaned-up store and a category shows only its facts", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: MIGRATED }));
    render(<Memory />);
    const column = await screen.findByRole("navigation", { name: "Categories" });
    expect(
      within(column)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["All 7", "Games 1", "Hardware 1", "About you 5"]);
    expect(within(column).getByRole("button", { name: "All 7" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    // Each shown fact's own text, group by group.
    const rowTexts = () =>
      ["About you", "What you like"].flatMap((name) => {
        const list = screen.queryByRole("list", { name });
        if (!list) return [];
        return within(list)
          .getAllByRole("listitem")
          .map((item) => item.querySelector("p")?.textContent ?? "");
      });
    expect(rowTexts()).toEqual([
      "Drinks green tea",
      "Has a dog called Biscuit",
      "Runs on Sundays",
      "Plays after the kids are in bed",
      "Likes jazz while coding",
      "Plays World of Warcraft",
      "Has an RTX 4080",
    ]);
    expect(rowTexts().filter((text) => text.includes("/"))).toEqual([]);

    await userEvent.click(within(column).getByRole("button", { name: "Games 1" }));
    expect(within(column).getByRole("button", { name: "Games 1" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(rowTexts()).toEqual(["Plays World of Warcraft"]);

    await userEvent.click(within(column).getByRole("button", { name: "About you 5" }));
    expect(rowTexts()).toEqual([
      "Drinks green tea",
      "Has a dog called Biscuit",
      "Runs on Sundays",
      "Plays after the kids are in bed",
      "Likes jazz while coding",
    ]);

    await userEvent.click(within(column).getByRole("button", { name: "All 7" }));
    expect(rowTexts()).toHaveLength(7);
  });

  it("search finds a fact by its other name", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: MIGRATED }));
    render(<Memory />);
    const box = await screen.findByLabelText("Search what it knows");
    await userEvent.type(box, "wow");
    expect(screen.getByRole("list", { name: "What you like" })).toHaveTextContent(
      "Plays World of Warcraft",
    );
    expect(screen.queryByText("Has an RTX 4080")).toBeNull();
    expect(screen.queryByRole("list", { name: "About you" })).toBeNull();

    await userEvent.clear(box);
    await userEvent.type(box, "gpu");
    expect(screen.getByText("Has an RTX 4080")).toBeInTheDocument();
    expect(screen.queryByText("Plays World of Warcraft")).toBeNull();

    // Search and the category column narrow together.
    await userEvent.click(screen.getByRole("button", { name: "Games 1" }));
    expect(screen.getByText("None matched.")).toBeInTheDocument();
  });

  it("the cleanup banner says what went and Undo brings it back without asking", async () => {
    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      api.getMemory.mockResolvedValue(
        notes({ rows: MIGRATED, cleanup: { cleaned: 1310, undoUntil: "2026-12-31" } }),
      );
      api.undoProfileCleanup.mockResolvedValue(notes({ rows: MIGRATED }));
      render(<Memory />);
      const banner = await screen.findByRole("group", { name: "Cleanup" });
      expect(banner).toHaveTextContent(
        "Cleaned up 1,310 old entries from scanned folders, sites and PC readings; a short summary took their place. Undo brings them back until 2026-12-31.",
      );
      await userEvent.click(within(banner).getByRole("button", { name: "Undo" }));
      expect(api.undoProfileCleanup).toHaveBeenCalledTimes(1);
      expect(await screen.findByText("Undone. The old entries are back.")).toBeInTheDocument();
      expect(screen.queryByRole("group", { name: "Cleanup" })).toBeNull();
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("the cleanup banner shows on the web without Undo, which stays on the computer", async () => {
    api.getMemory.mockResolvedValue(
      notes({ rows: MIGRATED, cleanup: { cleaned: 1, undoUntil: "2026-12-31" } }),
    );
    render(<Memory />);
    const banner = await screen.findByRole("group", { name: "Cleanup" });
    expect(banner).toHaveTextContent("Cleaned up 1 old entry from scanned folders");
    expect(within(banner).queryByRole("button")).toBeNull();
  });

  it("a generated USER.md is read-only and says where to change it", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: MIGRATED }));
    api.getMemoryFiles.mockResolvedValue(memFiles({ user: GENERATED_USER_MD, userPrev: true }));
    render(<Memory />);
    await userEvent.click(await screen.findByRole("tab", { name: "About you (USER.md)" }));
    expect(screen.getByLabelText("USER.md")).toHaveValue(GENERATED_USER_MD);
    expect(screen.getByLabelText("USER.md")).toHaveAttribute("readonly");
    expect(screen.getByRole("button", { name: "Save USER.md" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Restore previous copy" })).toBeDisabled();
    expect(
      screen.getByText(
        "Generated from About you, so it can't be edited here. Change a fact above and this file follows.",
      ),
    ).toBeInTheDocument();
    // A hand-written SOUL.md stays editable.
    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByLabelText("SOUL.md")).not.toHaveAttribute("readonly");
    expect(screen.getByRole("button", { name: "Restore previous copy" })).toBeEnabled();
  });

  it("refreshes generated USER.md after a card change and keeps the SOUL.md draft", async () => {
    const newest = GENERATED_USER_MD + "- Updated profile card\n";
    api.getMemory.mockResolvedValue(notes({ rows: MIGRATED }));
    api.getMemoryFiles
      .mockResolvedValueOnce(memFiles({ user: GENERATED_USER_MD }))
      .mockResolvedValueOnce(memFiles({ user: newest, soul: "Externally updated voice.\n" }));
    render(<Memory />);
    await userEvent.click(await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    const soul = screen.getByLabelText("SOUL.md");
    await userEvent.clear(soul);
    await userEvent.type(soul, "Unsaved voice");
    act(() => notifyPersonalChange());
    await userEvent.click(screen.getByRole("tab", { name: "About you (USER.md)" }));
    await waitFor(() => expect(screen.getByLabelText("USER.md")).toHaveValue(newest));
    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByLabelText("SOUL.md")).toHaveValue("Unsaved voice");
  });

  it("groups lines, searches them, and edits, pauses and forgets one", async () => {
    const learned = notes({ rows: [NIGHTS, DOG] });
    api.getMemory.mockResolvedValue(learned);
    api.editMemoryRow.mockResolvedValue(learned);
    api.pauseMemoryRow.mockResolvedValue(learned);
    api.forgetMemoryRow.mockResolvedValue(notes());
    render(<Memory />);
    const about = await screen.findByRole("list", { name: "About you" });
    const routines = screen.getByRole("list", { name: "Your routines" });
    // About you comes before Your routines, whatever order the rows arrive in.
    expect(
      about.compareDocumentPosition(routines) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(routines).toHaveTextContent("Paused, not used · you said it in chat · 2026-11-02");

    await userEvent.type(screen.getByLabelText("Search what it knows"), "biscuit");
    expect(screen.queryByRole("list", { name: "Your routines" })).toBeNull();
    await userEvent.clear(screen.getByLabelText("Search what it knows"));
    await userEvent.type(screen.getByLabelText("Search what it knows"), "zebra");
    expect(screen.getByText("None matched.")).toBeInTheDocument();
    await userEvent.clear(screen.getByLabelText("Search what it knows"));

    await userEvent.click(screen.getByRole("button", { name: "Edit Has a dog called Biscuit" }));
    const box = screen.getByLabelText("Edit text for Has a dog called Biscuit");
    await userEvent.clear(box);
    await userEvent.type(box, "Has two dogs");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.editMemoryRow).toHaveBeenCalledWith("mem-dog", "Has two dogs");
    // The row's buttons come back only once the edit lands; waiting on its
    // note keeps the next click from racing it.
    expect(await screen.findByText("Saved in your words.")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Don't use Has a dog called Biscuit" }));
    expect(api.pauseMemoryRow).toHaveBeenCalledWith("mem-dog", true);
    expect(await screen.findByText("Kept, but not used until you say so.")).toBeInTheDocument();
    await userEvent.click(
      screen.getByRole("button", { name: "Use again Plays after the kids are in bed" }),
    );
    expect(api.pauseMemoryRow).toHaveBeenCalledWith("mem-nights", false);
    expect(await screen.findByText("In use again.")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Edit Plays after the kids are in bed" }),
      "a paused line is used again before it is edited",
    ).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Forget Has a dog called Biscuit" }));
    expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-dog");
    expect(await screen.findByText(/Nothing learned yet/)).toBeInTheDocument();
  });

  it("pins a Personal card and rolls back an auto SOUL update", async () => {
    const learned = notes({ rows: [DOG] });
    api.getMemory.mockResolvedValue(learned);
    api.pinMemoryRow.mockResolvedValue(notes({ rows: [{ ...DOG, pinned: true }] }));
    api.getMemoryFiles.mockResolvedValue(
      memFiles({
        soulRollback: {
          reason: "dialogue_reflect: soul drift (Keeps replies curt and dry)",
          seq: 3,
          canRollback: true,
        },
      }),
    );
    api.rollbackSoulMemory.mockResolvedValue(
      memFiles({ soul: "Be brief.\n", soulRollback: null }),
    );
    render(<Memory />);
    await screen.findByRole("button", { name: "Pin Has a dog called Biscuit" });
    await userEvent.click(screen.getByRole("button", { name: "Pin Has a dog called Biscuit" }));
    expect(api.pinMemoryRow).toHaveBeenCalledWith("mem-dog", true);
    expect(
      await screen.findByText("Pinned. Later reflection will leave this card alone."),
    ).toBeInTheDocument();

    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByRole("group", { name: "SOUL auto-update rollback" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Rollback" }));
    expect(api.rollbackSoulMemory).toHaveBeenCalled();
    expect(await screen.findByText("SOUL.md restored to the previous copy.")).toBeInTheDocument();
  });

  it("adds a line in your words under the group you pick", async () => {
    api.getMemory.mockResolvedValue(notes());
    api.addPersonalFact.mockResolvedValue(notes({ rows: [NIGHTS] }));
    render(<Memory />);
    await userEvent.selectOptions(await screen.findByLabelText("Group"), "routines");
    await userEvent.type(
      screen.getByLabelText("Add something about you"),
      "Plays after the kids are in bed",
    );
    await userEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(api.addPersonalFact).toHaveBeenCalledWith("Plays after the kids are in bed", "routines");
    expect(await screen.findByRole("list", { name: "Your routines" })).toBeInTheDocument();
    expect(screen.getByLabelText("Add something about you")).toHaveValue("");
  });

  it("export and wipe stay off the web", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    render(<Memory />);
    await screen.findByRole("list", { name: "About you" });
    expect(screen.queryByRole("button", { name: "Export to Downloads" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Wipe everything" })).toBeNull();
  });

  it("on the desktop, export says where the copy went and wipe asks first", async () => {
    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
      api.exportPersonal.mockResolvedValue("/home/me/Downloads/what it knows.md");
      api.wipePersonal.mockResolvedValue({
        removed: 1,
        locked: 0,
        notes: notes({ global: "# MEMORY.md\n" }),
      });
      render(<Memory />);
      await userEvent.click(await screen.findByRole("button", { name: "Export to Downloads" }));
      expect(
        await screen.findByText("Saved to /home/me/Downloads/what it knows.md."),
      ).toBeInTheDocument();

      api.exportMemoryWiki.mockResolvedValue(
        "The wiki in /home/user/.config/GrokHub/amr/wiki has 3 pages (3 changed, 0 removed). 1 private line stays out of it.",
      );
      await userEvent.click(screen.getByRole("button", { name: "Update wiki" }));
      expect(api.exportMemoryWiki).toHaveBeenCalledTimes(1);
      expect(
        await screen.findByText(
          "The wiki in /home/user/.config/GrokHub/amr/wiki has 3 pages (3 changed, 0 removed). 1 private line stays out of it.",
        ),
      ).toBeInTheDocument();

      await userEvent.click(screen.getByRole("button", { name: "Wipe everything" }));
      expect(api.wipePersonal).not.toHaveBeenCalled();
      expect(screen.getByRole("group", { name: "Wipe everything?" })).toHaveTextContent("export first");
      await userEvent.click(screen.getByRole("button", { name: "Wipe for good" }));
      expect(api.wipePersonal).toHaveBeenCalledTimes(1);
      expect(await screen.findByText("Wiped 1 lines. Personal is empty.")).toBeInTheDocument();
      expect(screen.getByLabelText("Global notes")).toHaveValue("# MEMORY.md\n");
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("keeps the map off the web app, where the store's links can't be read", async () => {
    api.getMemory.mockResolvedValue(notes({ amr: true, rows: [DOG] }));
    render(<Memory />);
    await screen.findByRole("list", { name: "About you" });
    expect(screen.queryByRole("tab", { name: "Map" })).toBeNull();
  });

  it("on the desktop with the memory store on, switches to the map and settles a disagreement", async () => {
    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      api.getMemory.mockResolvedValue(notes({ amr: true, rows: [DOG, LUNCH] }));
      api.forgetMemoryRow.mockResolvedValue(notes({ amr: true, rows: [DOG] }));
      render(<Memory />);
      expect(await screen.findByRole("tab", { name: "List" })).toHaveAttribute("aria-selected", "true");
      expect(screen.getByRole("list", { name: "About you" })).toBeVisible();
      await userEvent.click(screen.getByRole("tab", { name: "Map" }));
      expect(screen.getByText("Map of 2 lines")).toBeVisible();
      expect(screen.queryByLabelText("Search what it knows")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Keep the dog line" }));
      expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-lunch");
      expect(await screen.findByText("Kept one line and forgot the other.")).toBeInTheDocument();
      expect(screen.getByText("Map of 1 lines")).toBeVisible();
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("renders contextual card fields, matches them in search, and explains SOUL/USER/MEMORY boundaries", async () => {
    const ctxRow = {
      id: "ctx-1",
      text: "Prefers autonomous end-to-end tool verification",
      source: "reflected from chat (turn 4)",
      updated: "2026-12-02T00:00:00Z",
      proposed: false,
      paused: false,
      group: "How you like things done",
      corrects: "",
      category: "workflow",
      aliases: [],
      whySaved: "Requested full verification before stopping at planning checkpoints",
      learned: "Run edits and test suites in one pass",
      continueLearning: "Track fastest regression checks per crate",
    };
    api.getMemory.mockResolvedValue(notes({ amr: true, rows: [ctxRow, DOG] }));
    api.reflectMemory.mockResolvedValue({
      status: "Reflect: checked 1 chat, added 1",
      diff: "+ Prefers autonomous end-to-end tool verification",
      boundaryNote:
        "Saved details stay in your Personal cards, separate from SOUL.md (how Nyx responds), MEMORY.md (manual notes), and USER.md (your generated profile).",
      files: memFiles(),
    });
    render(<Memory />);

    const boundaries = await screen.findByRole("region", { name: "Memory boundaries" });
    expect(boundaries).toHaveTextContent("Personal contextual cards");
    expect(boundaries).toHaveTextContent("SOUL.md");
    expect(boundaries).toHaveTextContent("USER.md");
    expect(boundaries).toHaveTextContent("MEMORY.md");

    const list = screen.getByRole("list", { name: "How you like things done" });
    expect(list).toHaveTextContent("Workflow");
    expect(list).toHaveTextContent("Why saved");
    expect(list).toHaveTextContent(
      "Requested full verification before stopping at planning checkpoints",
    );
    expect(list).toHaveTextContent("What was learned");
    expect(list).toHaveTextContent("Run edits and test suites in one pass");
    expect(list).toHaveTextContent("Continue learning");
    expect(list).toHaveTextContent("Track fastest regression checks per crate");

    await userEvent.type(screen.getByLabelText("Search what it knows"), "regression");
    expect(screen.getByRole("list", { name: "How you like things done" })).toBeVisible();
    expect(screen.queryByRole("list", { name: "About you" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Review chats for memories" }));
    const lastReflect = await screen.findByLabelText("Last reflect");
    expect(lastReflect).toHaveTextContent("separate from SOUL.md (how Nyx responds), MEMORY.md");
  });

  it("cleans up legacy raw chat noise and supports Undo on desktop while hiding cleanup on web", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG], noiseCount: 2 }));
    const webView = render(<Memory />);
    await screen.findByRole("list", { name: "About you" });
    expect(screen.queryByRole("group", { name: "Raw chat cleanup" })).toBeNull();
    webView.unmount();

    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      const afterClean = notes({
        rows: [DOG],
        noiseCount: 0,
        noiseCleanup: { cleaned: 2, undoUntil: "2027-01-01" },
      });
      api.getMemory.mockResolvedValue(notes({ rows: [DOG], noiseCount: 2 }));
      api.cleanupRawChatNoise.mockResolvedValue({
        cleaned: 2,
        locked: 0,
        message:
          "Archived 2 raw chat quote cards from Personal contextual memory. SOUL.md, MEMORY.md, and USER.md were not touched.",
        notes: afterClean,
      });
      api.undoRawChatNoise.mockResolvedValue(notes({ rows: [DOG], noiseCount: 2 }));

      render(<Memory />);
      const banner = await screen.findByRole("group", { name: "Raw chat cleanup" });
      expect(banner).toHaveTextContent("Found 2 legacy raw chat quotes");
      await userEvent.click(within(banner).getByRole("button", { name: "Clean up chat noise" }));
      expect(api.cleanupRawChatNoise).toHaveBeenCalledTimes(1);
      expect(
        await screen.findByText(
          "Archived 2 raw chat quote cards from Personal contextual memory. SOUL.md, MEMORY.md, and USER.md were not touched.",
        ),
      ).toBeInTheDocument();

      const undoBanner = screen.getByRole("group", { name: "Raw chat cleanup undo" });
      expect(undoBanner).toHaveTextContent("Undo brings them back until 2027-01-01.");
      await userEvent.click(within(undoBanner).getByRole("button", { name: "Undo" }));
      expect(api.undoRawChatNoise).toHaveBeenCalledTimes(1);
      expect(
        await screen.findByText("Undone. The archived chat cards are back."),
      ).toBeInTheDocument();
      expect(screen.getByRole("group", { name: "Raw chat cleanup" })).toBeVisible();
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("Forget shows a 10 s Undo toast and clicking Undo restores the row", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG, LUNCH] }));
    api.forgetMemoryRow.mockResolvedValue(notes({ rows: [LUNCH] }));
    api.undoForgetMemoryRow.mockResolvedValue(notes({ rows: [DOG, LUNCH] }));
    render(<Memory />);

    const list = await screen.findByRole("list", { name: "About you" });
    expect(list).toHaveTextContent("Has a dog called Biscuit");
    await userEvent.click(screen.getByRole("button", { name: "Forget Has a dog called Biscuit" }));
    expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-dog");
    expect(await screen.findByText("Forgotten.")).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "About you" })).not.toHaveTextContent(
      "Has a dog called Biscuit",
    );

    const toasts = screen.getByRole("list", { name: "Recent notifications" });
    expect(toasts).toHaveTextContent('Forgot "Has a dog called Biscuit"');
    await userEvent.click(within(toasts).getByRole("button", { name: "Undo" }));
    expect(api.undoForgetMemoryRow).toHaveBeenCalledWith("mem-dog");
    expect(await screen.findByText("Restored to Personal.")).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "About you" })).toHaveTextContent(
      "Has a dog called Biscuit",
    );
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
  });

  it("Forget Undo toast stays open for 10 s and dismisses once the 10 s window expires", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getMemory.mockResolvedValue(notes({ rows: [LUNCH] }));
      api.forgetMemoryRow.mockResolvedValue(notes({ rows: [] }));
      render(<Memory />);

      await userEvent.click(await screen.findByRole("button", { name: "Forget Lunch is at noon on Friday" }));
      expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-lunch");
      const toasts = await screen.findByRole("list", { name: "Recent notifications" });
      expect(within(toasts).getByRole("button", { name: "Undo" })).toBeVisible();

      act(() => {
        vi.advanceTimersByTime(9_000);
      });
      expect(
        within(screen.getByRole("list", { name: "Recent notifications" })).getByRole("button", {
          name: "Undo",
        }),
      ).toBeVisible();

      act(() => {
        vi.advanceTimersByTime(1_000);
      });
      expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("Map keep-one shows an Undo toast and Undo restores the dropped row to the map", async () => {
    const w = window as unknown as Record<string, unknown>;
    w.__TAURI_INTERNALS__ = {};
    try {
      api.getMemory.mockResolvedValue(notes({ amr: true, rows: [DOG, LUNCH] }));
      api.forgetMemoryRow.mockResolvedValue(notes({ amr: true, rows: [DOG] }));
      api.undoForgetMemoryRow.mockResolvedValue(notes({ amr: true, rows: [DOG, LUNCH] }));
      render(<Memory />);

      await userEvent.click(await screen.findByRole("tab", { name: "Map" }));
      expect(screen.getByText("Map of 2 lines")).toBeVisible();
      await userEvent.click(screen.getByRole("button", { name: "Keep the dog line" }));
      expect(api.forgetMemoryRow).toHaveBeenCalledWith("mem-lunch");
      expect(screen.getByText("Map of 1 lines")).toBeVisible();

      const toasts = await screen.findByRole("list", { name: "Recent notifications" });
      expect(toasts).toHaveTextContent('Forgot "Lunch is at noon on Friday"');
      await userEvent.click(within(toasts).getByRole("button", { name: "Undo" }));
      expect(api.undoForgetMemoryRow).toHaveBeenCalledWith("mem-lunch");
      expect(await screen.findByText("Map of 2 lines")).toBeVisible();
    } finally {
      delete w.__TAURI_INTERNALS__;
    }
  });

  it("shows an error when Forget Undo fails", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.forgetMemoryRow.mockResolvedValue(notes({ rows: [] }));
    api.undoForgetMemoryRow.mockRejectedValue("Could not restore mem-dog.");
    render(<Memory />);

    await userEvent.click(await screen.findByRole("button", { name: "Forget Has a dog called Biscuit" }));
    const toasts = await screen.findByRole("list", { name: "Recent notifications" });
    await userEvent.click(within(toasts).getByRole("button", { name: "Undo" }));
    expect(api.undoForgetMemoryRow).toHaveBeenCalledWith("mem-dog");
    expect(await screen.findByText("Could not restore mem-dog.")).toBeInTheDocument();
    expect(screen.getByText(/Nothing learned yet/)).toBeInTheDocument();
  });

  it("offers Clear filters when search returns no matches and restores rows on click", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG, NIGHTS] }));
    render(<Memory />);
    const searchInput = await screen.findByRole("searchbox", { name: "Search what it knows" });
    await userEvent.type(searchInput, "nonexistent");
    expect(screen.getByText("None matched.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByText("Has a dog called Biscuit")).toBeInTheDocument();
    expect(searchInput).toHaveValue("");
  });

  it("shows Synced across devices on SOUL.md and USER.md only", async () => {
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.getMemoryFiles.mockResolvedValue(memFiles({ soul: "Be brief.", user: "Likes tea." }));
    render(<Memory />);
    await screen.findByLabelText("MEMORY.md");
    expect(screen.queryByText("Synced across devices")).toBeNull();

    await userEvent.click(screen.getByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByText("Synced across devices")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("tab", { name: "About you (USER.md)" }));
    expect(screen.getByText("Synced across devices")).toBeInTheDocument();
  });

  it("silently updates a clean SOUL.md when memory-docs-changed fires", async () => {
    let fireSync: (() => void) | null = null;
    api.onMemoryDocsChanged.mockImplementation(async (handler) => {
      fireSync = handler;
      return () => {};
    });
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.getMemoryFiles
      .mockResolvedValueOnce(memFiles({ soul: "Original soul." }))
      .mockResolvedValueOnce(memFiles({ soul: "Remote updated soul." }));

    render(<Memory />);
    await userEvent.click(await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    expect(screen.getByLabelText("SOUL.md")).toHaveValue("Original soul.");

    await act(async () => {
      fireSync?.();
    });
    await waitFor(() => expect(screen.getByLabelText("SOUL.md")).toHaveValue("Remote updated soul."));
    expect(screen.queryByRole("group", { name: "Remote update for SOUL.md" })).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("preserves dirty SOUL.md draft and shows inline remote version preview on sync conflict", async () => {
    let fireSync: (() => void) | null = null;
    api.onMemoryDocsChanged.mockImplementation(async (handler) => {
      fireSync = handler;
      return () => {};
    });
    api.getMemory.mockResolvedValue(notes({ rows: [DOG] }));
    api.getMemoryFiles
      .mockResolvedValueOnce(memFiles({ soul: "Base soul." }))
      .mockResolvedValueOnce(memFiles({ soul: "Incoming remote soul." }));

    render(<Memory />);
    await userEvent.click(await screen.findByRole("tab", { name: "How Nyx responds (SOUL.md)" }));
    const soul = screen.getByLabelText("SOUL.md");
    await userEvent.clear(soul);
    await userEvent.type(soul, "My unsaved draft.");

    await act(async () => {
      fireSync?.();
    });
    const banner = await screen.findByRole("group", { name: "Remote update for SOUL.md" });
    expect(soul).toHaveValue("My unsaved draft.");
    expect(banner).toHaveTextContent("Incoming remote soul.");
    expect(within(banner).getByRole("button", { name: "Keep mine" })).toBeInTheDocument();
    expect(within(banner).getByRole("button", { name: "Load the file" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows a Private pill on privateSensitive rows and hides duplicated metadata", async () => {
    const privateRow: MemoryRow = {
      ...DOG,
      id: "mem-private",
      text: "Uses quiet evening routines",
      group: "About you",
      category: "about",
      whySaved: "Uses quiet evening routines.",
      learned: "Uses quiet evening routines",
      continueLearning: "Confirm if weekend schedules differ",
      privateSensitive: true,
    };
    const distinctRow: MemoryRow = {
      ...DOG,
      id: "mem-distinct",
      text: "Always use K2 Plus calibration except for TPU",
      group: "What you like",
      category: "hardware",
      whySaved: "Standing slicer preference",
      learned: "K2 Plus is default except TPU",
      continueLearning: "",
      privateSensitive: false,
    };
    api.getMemory.mockResolvedValue(notes({ rows: [privateRow, distinctRow] }));
    render(<Memory />);

    const privateCard = (await screen.findByText("Uses quiet evening routines")).closest("li")!;
    const pill = within(privateCard).getByText("Private");
    expect(pill).toHaveClass("memory-badge-private");
    expect(within(privateCard).queryByText("Why saved")).toBeNull();
    expect(within(privateCard).queryByText("What was learned")).toBeNull();
    expect(within(privateCard).getByText("Confirm if weekend schedules differ")).toBeInTheDocument();

    const distinctCard = screen.getByText("Always use K2 Plus calibration except for TPU").closest("li")!;
    expect(within(distinctCard).queryByText("Private")).toBeNull();
    expect(within(distinctCard).getByText("Standing slicer preference")).toBeInTheDocument();
    expect(within(distinctCard).getByText("K2 Plus is default except TPU")).toBeInTheDocument();
  });
});

