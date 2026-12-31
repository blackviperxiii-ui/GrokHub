import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ChatRow,
  ChatTab,
  DeleteAllResult,
  ProjectNode,
  QuickChip,
  ReadOnlyRow,
  SavedFile,
  Settings,
  StepRow,
  Transcript,
} from "./api";

const api = vi.hoisted(() => ({
  listChats: vi.fn<() => Promise<ChatRow[]>>(),
  searchChats: vi.fn<(query: string) => Promise<ChatRow[]>>(),
  renameChat: vi.fn<(id: string, title: string) => Promise<void>>(),
  chatTabSoftDelete: vi.fn<(id: string) => Promise<ChatTab>>(),
  chatTabRestoreDeleted: vi.fn<(id: string) => Promise<ChatTab>>(),
  listDeletedChats: vi.fn<() => Promise<ChatTab[]>>(),
  exportChat: vi.fn<(id: string) => Promise<SavedFile>>(),
  openSaved: vi.fn<(token: string) => Promise<void>>(),
  revealSaved: vi.fn<(token: string) => Promise<void>>(),
  pinChat: vi.fn<(id: string) => Promise<boolean>>(),
  listProjectNodes: vi.fn<() => Promise<ProjectNode[]>>(),
  listReadOnlyChats: vi.fn<(query: string) => Promise<ReadOnlyRow[]>>(),
  viewReadOnlyChat: vi.fn<(id: string) => Promise<Transcript>>(),
  searchSteps: vi.fn<(query: string) => Promise<StepRow[]>>(),
  deleteAllChats: vi.fn<() => Promise<DeleteAllResult>>(),
  cancelDeleteAll: vi.fn<() => Promise<void>>(),
  // What the Chat page calls when it mounts ("Delete all and the open chat").
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  quickChips: vi.fn<() => Promise<QuickChip[]>>(),
  slashHits: vi.fn<() => Promise<never[]>>(),
  helperQuestions: vi.fn<() => Promise<never[]>>(),
  onChatEvent: vi.fn<() => Promise<() => void>>(),
  onEventGap: vi.fn<() => Promise<() => void>>(),
  onFileDrop: vi.fn<() => Promise<() => void>>(),
  listChatDeferredAttachments: vi.fn(() => Promise.resolve([])),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return { ...chatTabApiStubs(), ...api };
});
vi.mock("./autoSetupApi", () => ({ settingAsk: () => Promise.resolve(null) }));

import { Chat } from "./Chat";
import stylesCss from "./styles.css?raw";
import {
  DELETE_ALL_ARM_MS,
  DELETE_ALL_NONE,
  grouped,
  History,
  HISTORY_CAPPED,
  HISTORY_EMPTY,
  HISTORY_NO_HITS,
  movedLine,
  projectTree,
  SEARCH_CAP,
  SEARCH_DELAY_MS,
} from "./History";
import { groupOf } from "./when";

// Wednesday Oct 28 2026, 3 PM local.
const NOW = new Date(2026, 9, 28, 15, 0);
const at = (days: number, hour = 10) =>
  new Date(2026, 9, 28 - days, hour, 0).getTime();

const row = (id: string, title: string, updated: number): ChatRow => ({
  id,
  title,
  created: updated - 60_000,
  updated,
});

const TODAY = row("shell-a", "Fix the build", at(0, 9));
const WEEK = row("shell-b", "Plan a trip", at(3));
const OLD = row("shell-c", "Paint colours", at(20));

/** A tab-strip row, as Recently deleted lists it. */
const tab = (id: string, title: string): ChatTab => ({
  id,
  title,
  pinned: false,
  updated: 0,
  main: false,
});

/** The chat-tab calls every suite needs answered: nothing in the trash. */
function tabDefaults() {
  api.listDeletedChats.mockResolvedValue([]);
  api.chatTabSoftDelete.mockImplementation((id) =>
    Promise.resolve({ ...tab(id, ""), deletedAt: NOW.getTime() }),
  );
  api.chatTabRestoreDeleted.mockImplementation((id) =>
    Promise.resolve(tab(id, "")),
  );
}

/** The app's answer to the click that deletes: the chats it deleted. */
const gone = (ids: string[]): DeleteAllResult & { ids: string[] } => ({
  state: "deleted",
  count: ids.length,
  ids,
});

describe("grouping", () => {
  it("waits like the cabin's History search", () => {
    expect(SEARCH_DELAY_MS).toBe(250);
  });

  it("splits at local midnight and six days before it", () => {
    expect(groupOf(at(0, 0), NOW)).toBe("Today");
    expect(groupOf(at(1, 23), NOW)).toBe("This week");
    expect(groupOf(at(6, 0), NOW)).toBe("This week");
    expect(groupOf(at(7, 23), NOW)).toBe("Older");
    expect(
      grouped([TODAY, WEEK, OLD], NOW).map(([g, rows]) => [
        g,
        rows.map((r) => r.id),
      ]),
    ).toEqual([
      ["Today", ["shell-a"]],
      ["This week", ["shell-b"]],
      ["Older", ["shell-c"]],
    ]);
    expect(grouped([OLD], NOW).map(([g]) => g)).toEqual(["Older"]);
  });
});

describe("History", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
    for (const fn of Object.values(api)) fn.mockReset();
    api.listChats.mockResolvedValue([TODAY, WEEK, OLD]);
    api.renameChat.mockResolvedValue();
    tabDefaults();
    api.listProjectNodes.mockResolvedValue([]);
    api.listReadOnlyChats.mockResolvedValue([]);
    api.searchSteps.mockResolvedValue([]);
    api.cancelDeleteAll.mockResolvedValue();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("lists the saved chats under Today, This week and Older", async () => {
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    const today = await screen.findByRole("region", { name: "Today" });
    expect(
      within(today).getByRole("listitem", { name: "Fix the build" }),
    ).toBeVisible();
    expect(
      within(screen.getByRole("region", { name: "This week" })).getByText(
        "Plan a trip",
      ),
    ).toBeVisible();
    expect(
      within(screen.getByRole("region", { name: "Older" })).getByText(
        "Paint colours",
      ),
    ).toBeVisible();
    expect(api.searchChats).not.toHaveBeenCalled();
  });

  it("says so when there are none", async () => {
    api.listChats.mockResolvedValue([]);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    expect(await screen.findByText(HISTORY_EMPTY)).toBeVisible();
  });

  it("a click opens the chat", async () => {
    const onOpen = vi.fn();
    render(<History onOpen={onOpen} onDeleted={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /^Plan a trip/ }),
    );
    expect(onOpen).toHaveBeenCalledWith("shell-b");
  });

  it("searches once typing pauses, and only the newest search fills the page", async () => {
    api.searchChats.mockImplementation((q) =>
      Promise.resolve(q === "trip" ? [WEEK] : []),
    );
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    const box = screen.getByRole("searchbox", { name: "Search chats" });
    await userEvent.type(box, "trip");
    // Not on every key: the search waits for the pause.
    expect(api.searchChats).not.toHaveBeenCalled();
    await waitFor(() => expect(api.searchChats).toHaveBeenCalledWith("trip"));
    expect(api.searchChats).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByText("Fix the build")).toBeNull());
    expect(screen.getByText("Plan a trip")).toBeVisible();

    await userEvent.type(box, "zz");
    expect(await screen.findByText(HISTORY_NO_HITS)).toBeVisible();
    expect(api.searchChats).toHaveBeenLastCalledWith("tripzz");

    await userEvent.clear(box);
    expect(await screen.findByText("Fix the build")).toBeVisible();
  });

  it("Delete moves the chat to Recently deleted at once, and Undo brings it back", async () => {
    const onDeleted = vi.fn();
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Plan a trip" }),
    );
    // Recently deleted now holds it; the app still lists it as saved.
    api.listDeletedChats.mockResolvedValue([tab("shell-b", "Plan a trip")]);
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete" }));
    // No question first: the delete can be undone.
    expect(screen.queryByRole("group", { name: "Delete Plan a trip?" })).toBeNull();
    expect(api.chatTabSoftDelete).toHaveBeenCalledWith("shell-b");
    expect(
      await screen.findByText("Moved Plan a trip to Recently deleted."),
    ).toBeVisible();
    expect(onDeleted).toHaveBeenCalledWith("shell-b");
    expect(movedLine("Plan a trip")).toBe("Moved Plan a trip to Recently deleted.");
    await waitFor(() =>
      expect(screen.queryByRole("listitem", { name: "Plan a trip" })).toBeNull(),
    );
    expect(screen.getByText("Fix the build")).toBeVisible();

    api.listDeletedChats.mockResolvedValue([]);
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.chatTabRestoreDeleted).toHaveBeenCalledWith("shell-b");
    expect(
      await screen.findByRole("listitem", { name: "Plan a trip" }),
    ).toBeVisible();
    expect(screen.queryByText("Moved Plan a trip to Recently deleted.")).toBeNull();
    expect(api.chatTabSoftDelete).toHaveBeenCalledTimes(1);
  });

  it("leaves chats in Recently deleted off the page, and Delete all says it takes them too", async () => {
    api.listChats.mockResolvedValue([TODAY, WEEK]);
    api.listDeletedChats.mockResolvedValue([tab("shell-b", "Plan a trip")]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 2 });
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    expect(await screen.findByText("Fix the build")).toBeVisible();
    expect(screen.queryByText("Plan a trip")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    await screen.findByRole("button", { name: "Delete all 2 chats?" });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Click again to delete every chat and its saved files, Recently deleted included. This can't be undone.",
    );
  });

  it("Rename saves the new name and shows it", async () => {
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const name = screen.getByRole("textbox", { name: "Chat name" });
    await userEvent.clear(name);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    api.listChats.mockResolvedValue([{ ...TODAY, title: "CI fix" }, WEEK, OLD]);
    await userEvent.type(name, "CI fix{Enter}");
    expect(api.renameChat).toHaveBeenCalledWith("shell-a", "CI fix");
    expect(
      await screen.findByRole("button", { name: /^CI fix/ }),
    ).toBeVisible();
  });

  it("shows a failed delete as an error and keeps the row", async () => {
    api.chatTabSoftDelete.mockRejectedValue("disk full");
    const onDeleted = vi.fn();
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete" }));
    expect(await screen.findByText("disk full")).toHaveClass("status--error");
    expect(onDeleted).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(screen.getByText("Fix the build")).toBeVisible();
  });

  it("Escape drops a rename, and the same name again asks the app for nothing", async () => {
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    await userEvent.type(
      screen.getByRole("textbox", { name: "Chat name" }),
      " again{Escape}",
    );
    expect(screen.queryByRole("textbox", { name: "Chat name" })).toBeNull();
    expect(screen.getByRole("button", { name: /^Fix the build/ })).toBeVisible();

    await userEvent.click(
      screen.getByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const name = screen.getByRole("textbox", { name: "Chat name" });
    await userEvent.clear(name);
    await userEvent.type(name, "  Fix the build  {Enter}");
    expect(screen.queryByRole("textbox", { name: "Chat name" })).toBeNull();
    expect(api.renameChat).not.toHaveBeenCalled();

    await userEvent.click(
      screen.getByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const again = screen.getByRole("textbox", { name: "Chat name" });
    await userEvent.clear(again);
    await userEvent.type(again, "  CI fix  {Enter}");
    expect(api.renameChat).toHaveBeenCalledWith("shell-a", "CI fix");
  });

  it("a search that fills the cap says only the first matches show", async () => {
    expect(SEARCH_CAP).toBe(200);
    expect(HISTORY_CAPPED).toBe(
      "Showing the first 200 matches. Type more to narrow the search.",
    );
    const many = Array.from({ length: SEARCH_CAP }, (_, n) =>
      row(`shell-hit-${n}`, `Trip ${n}`, at(20)),
    );
    api.searchChats.mockImplementation((q) =>
      Promise.resolve(q === "trip" ? many : many.slice(0, 3)),
    );
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    expect(screen.queryByText(HISTORY_CAPPED)).toBeNull();
    const box = screen.getByRole("searchbox", { name: "Search chats" });
    await userEvent.type(box, "trip");
    expect(await screen.findByText(HISTORY_CAPPED)).toBeVisible();
    await userEvent.type(box, " 1");
    await waitFor(() => expect(screen.queryByText(HISTORY_CAPPED)).toBeNull());
    expect(screen.getByText("Trip 2")).toBeVisible();
  });

  it("Export saves the chat and the card opens or shows the file by its token", async () => {
    api.exportChat.mockResolvedValue({
      token: "saved-1",
      name: "Plan-a-trip-20261028-1500.md",
      folder: "Chats",
      path: "/home/user/Documents/Loadout/Chats/Plan-a-trip-20261028-1500.md",
      line: "Saved Plan-a-trip-20261028-1500.md to Chats",
      revealLabel: "Show in folder",
    });
    api.openSaved.mockResolvedValue();
    api.revealSaved.mockResolvedValue();
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Plan a trip" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Export" }));
    expect(api.exportChat).toHaveBeenCalledWith("shell-b");
    const card = await screen.findByRole("status", {
      name: "Saved Plan-a-trip-20261028-1500.md to Chats",
    });
    await userEvent.click(within(card).getByRole("button", { name: "Open" }));
    expect(api.openSaved).toHaveBeenCalledWith("saved-1");
    await userEvent.click(
      within(card).getByRole("button", { name: "Show in folder" }),
    );
    expect(api.revealSaved).toHaveBeenCalledWith("saved-1");
    await userEvent.click(within(card).getByRole("button", { name: "Close" }));
    expect(
      screen.queryByRole("status", { name: /Saved Plan-a-trip/ }),
    ).toBeNull();
  });

  it("a failed export says why and leaves no card", async () => {
    api.exportChat.mockRejectedValue(
      "Couldn't save the chat: the disk is full. Nothing was saved.",
    );
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "More for Fix the build" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Export" }));
    expect(
      await screen.findByText(
        "Couldn't save the chat: the disk is full. Nothing was saved.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open" })).toBeNull();
  });
});

const node = (
  id: string,
  name: string,
  kind: ProjectNode["kind"],
  parent: string | null = null,
): ProjectNode => ({
  id,
  name,
  kind,
  parent,
  open: true,
});

describe("Projects tree, Pinned group and read-only chats", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
    for (const fn of Object.values(api)) fn.mockReset();
    api.listProjectNodes.mockResolvedValue([]);
    api.listReadOnlyChats.mockResolvedValue([]);
    api.searchSteps.mockResolvedValue([]);
    api.cancelDeleteAll.mockResolvedValue();
    tabDefaults();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("builds the tree from parents, with a stray row at the top", () => {
    const tree = projectTree([
      node("f", "Boats", "folder"),
      node("p", "Pier", "project", "f"),
      node("q", "Loose", "project", "gone"),
    ]);
    expect(
      tree.map((t) => [t.node.name, t.children.map((c) => c.node.name)]),
    ).toEqual([
      ["Boats", ["Pier"]],
      ["Loose", []],
    ]);
  });

  it("lists a chat with a project attached by day, with the project's name on it", async () => {
    api.listChats.mockResolvedValue([{ ...TODAY, project: "grokhub" }, WEEK]);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    const today = await screen.findByRole("region", { name: "Today" });
    const row = within(today).getByRole("listitem", { name: "Fix the build" });
    expect(within(row).getByText("grokhub")).toBeVisible();
    expect(screen.queryByRole("region", { name: "Code sessions" })).toBeNull();
    const week = screen.getByRole("region", { name: "This week" });
    expect(within(week).getByText("Plan a trip")).toBeVisible();
    expect(within(week).queryByText("grokhub")).toBeNull();
  });

  it("lists pinned chats first, and the menu pins and unpins", async () => {
    api.listChats.mockResolvedValue([{ ...OLD, pinned: true }, TODAY]);
    api.pinChat.mockResolvedValue(false);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    const pinned = await screen.findByRole("region", { name: "Pinned" });
    expect(within(pinned).getByText("Paint colours")).toBeVisible();
    expect(screen.queryByRole("region", { name: "Older" })).toBeNull();
    expect(
      within(screen.getByRole("region", { name: "Today" })).getByText(
        "Fix the build",
      ),
    ).toBeVisible();
    await userEvent.click(
      screen.getByRole("button", { name: "More for Paint colours" }),
    );
    await userEvent.click(screen.getByRole("menuitem", { name: "Unpin" }));
    expect(api.pinChat).toHaveBeenCalledWith("shell-c");
    await userEvent.click(
      screen.getByRole("button", { name: "More for Fix the build" }),
    );
    expect(screen.getByRole("menuitem", { name: "Pin" })).toBeVisible();
  });

  it("Main's menu only exports: no pin, rename or delete", async () => {
    api.listChats.mockResolvedValue([
      { id: "shell-main-1", title: "Main", created: TODAY.created, updated: TODAY.updated, pinned: true, main: true },
      TODAY,
    ]);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "More for Main" }));
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Export"]);
    await userEvent.click(screen.getByRole("button", { name: "More for Fix the build" }));
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Pin",
      "Rename",
      "Export",
      "Delete",
    ]);
  });

  it("Delete all arms first and deletes nothing until the second click", async () => {
    const onDeleted = vi.fn();
    api.listChats.mockResolvedValue([TODAY, WEEK]);
    api.deleteAllChats
      .mockResolvedValueOnce({ state: "armed", count: 2 })
      .mockResolvedValueOnce(gone(["shell-a", "shell-b"]));
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await screen.findByText("Fix the build");
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    expect(
      await screen.findByRole("button", { name: "Delete all 2 chats?" }),
    ).toBeVisible();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Click again to delete every chat",
    );
    expect(onDeleted).not.toHaveBeenCalled();
    api.listChats.mockResolvedValue([]);
    await userEvent.click(
      screen.getByRole("button", { name: "Delete all 2 chats?" }),
    );
    await waitFor(() => expect(onDeleted).toHaveBeenCalledTimes(2));
    expect(onDeleted).toHaveBeenCalledWith("shell-a");
    expect(onDeleted).toHaveBeenCalledWith("shell-b");
    expect(await screen.findByText(HISTORY_EMPTY)).toBeVisible();
    expect(screen.getByRole("button", { name: "Delete all" })).toBeDisabled();
  });

  it("a too-quick second click stays armed, and Cancel disarms", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 1 });
    const onDeleted = vi.fn();
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await screen.findByText("Fix the build");
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    await userEvent.click(
      await screen.findByRole("button", { name: "Delete all 1 chat?" }),
    );
    expect(api.deleteAllChats).toHaveBeenCalledTimes(2);
    expect(
      screen.getByRole("button", { name: "Delete all 1 chat?" }),
    ).toBeVisible();
    expect(onDeleted).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.cancelDeleteAll).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Delete all" })).toBeVisible();
  });

  it("disarms by itself when the window lapses", async () => {
    vi.useRealTimers();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    api.listChats.mockResolvedValue([TODAY]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 1 });
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    await screen.findByRole("button", { name: "Delete all 1 chat?" });
    await vi.advanceTimersByTimeAsync(DELETE_ALL_ARM_MS + 100);
    expect(
      await screen.findByRole("button", { name: "Delete all" }),
    ).toBeVisible();
    expect(api.cancelDeleteAll).toHaveBeenCalledTimes(1);
    expect(api.deleteAllChats).toHaveBeenCalledTimes(1);
  });

  it("with a search typed, Delete all counts and reports the chats the app deletes, not the hits", async () => {
    const onDeleted = vi.fn();
    api.listChats.mockResolvedValue([TODAY, WEEK, OLD]);
    api.searchChats.mockResolvedValue([WEEK]);
    api.deleteAllChats
      .mockResolvedValueOnce({ state: "armed", count: 3 })
      .mockResolvedValueOnce(gone(["shell-a", "shell-b", "shell-c"]));
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await screen.findByText("Fix the build");
    await userEvent.type(
      screen.getByRole("searchbox", { name: "Search chats" }),
      "trip",
    );
    await waitFor(() => expect(screen.queryByText("Fix the build")).toBeNull());
    expect(screen.getByText("Plan a trip")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    expect(
      await screen.findByRole("button", { name: "Delete all 3 chats?" }),
    ).toBeVisible();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Click again to delete every chat and its saved files, not only the chats this search lists. This can't be undone.",
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Delete all 3 chats?" }),
    );
    await waitFor(() => expect(onDeleted).toHaveBeenCalledTimes(3));
    expect(onDeleted.mock.calls).toEqual([["shell-a"], ["shell-b"], ["shell-c"]]);
  });

  it("a search with no hits leaves Delete all on, and no chats at all says so", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.searchChats.mockResolvedValue([]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 0 });
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    await userEvent.type(
      screen.getByRole("searchbox", { name: "Search chats" }),
      "zz",
    );
    expect(await screen.findByText(HISTORY_NO_HITS)).toBeVisible();
    const button = screen.getByRole("button", { name: "Delete all" });
    expect(button).toBeEnabled();
    await userEvent.click(button);
    expect(await screen.findByText(DELETE_ALL_NONE)).toBeVisible();
    expect(DELETE_ALL_NONE).toBe("There are no saved chats to delete.");
    expect(screen.getByRole("button", { name: "Delete all" })).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.cancelDeleteAll).toHaveBeenCalledTimes(1);
  });

  it("leaving the page while Delete all is armed disarms it", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 1 });
    const page = (shown: boolean) => (
      <Activity mode={shown ? "visible" : "hidden"}>
        <History onOpen={() => {}} onDeleted={() => {}} />
      </Activity>
    );
    const { rerender } = render(page(true));
    await screen.findByText("Fix the build");
    // Coming and going with nothing armed asks the app for nothing.
    rerender(page(false));
    rerender(page(true));
    expect(api.cancelDeleteAll).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    await screen.findByRole("button", { name: "Delete all 1 chat?" });
    rerender(page(false));
    rerender(page(true));
    expect(
      await screen.findByRole("button", { name: "Delete all" }),
    ).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.cancelDeleteAll).toHaveBeenCalledTimes(1);
  });

  it("the Delete all button keeps keyboard focus while the app answers, so Enter again confirms", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    let answer: (result: DeleteAllResult) => void = () => {};
    api.deleteAllChats
      .mockImplementationOnce(
        () => new Promise<DeleteAllResult>((resolve) => (answer = resolve)),
      )
      .mockResolvedValueOnce(gone(["shell-a"]));
    const onDeleted = vi.fn();
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await screen.findByText("Fix the build");
    const button = screen.getByRole("button", { name: "Delete all" });
    button.focus();
    await userEvent.keyboard("{Enter}");
    expect(api.deleteAllChats).toHaveBeenCalledTimes(1);
    // A disabled button drops focus to the page in Chromium; this one only
    // says it is busy, and ignores a press until the app has answered.
    expect(button).toBeEnabled();
    expect(button).toHaveAttribute("aria-disabled", "true");
    expect(button).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(api.deleteAllChats).toHaveBeenCalledTimes(1);
    answer({ state: "armed", count: 1 });
    const armed = await screen.findByRole("button", {
      name: "Delete all 1 chat?",
    });
    expect(armed).toHaveFocus();
    await waitFor(() => expect(armed).toHaveAttribute("aria-disabled", "false"));
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(api.deleteAllChats).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(onDeleted).toHaveBeenCalledWith("shell-a"));
  });

  it("a held Enter on Delete all is one press: its key repeats never click", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.deleteAllChats.mockResolvedValue({ state: "armed", count: 1 });
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    const button = screen.getByRole("button", { name: "Delete all" });
    // A browser clicks the focused button on every Enter keydown, the
    // repeats of a held key included, unless the keydown is cancelled. A
    // repeat half a second after the first press would be the click that
    // deletes. fireEvent answers false when the keydown was cancelled.
    expect(fireEvent.keyDown(button, { key: "Enter" })).toBe(true);
    expect(fireEvent.keyDown(button, { key: "Enter", repeat: true })).toBe(false);
    await userEvent.click(button);
    const armed = await screen.findByRole("button", {
      name: "Delete all 1 chat?",
    });
    expect(fireEvent.keyDown(armed, { key: "Enter", repeat: true })).toBe(false);
    expect(fireEvent.keyDown(armed, { key: "Enter" })).toBe(true);
    // A held Tab still moves on past the button.
    expect(fireEvent.keyDown(armed, { key: "Tab", repeat: true })).toBe(true);
  });

  it("when Delete all stops part-way, the chats that went are reported and the reason shows", async () => {
    api.listChats.mockResolvedValue([TODAY, WEEK]);
    // The app's answer when the first chat went and the second could not.
    const stopped: DeleteAllResult & { ids: string[]; error: string } = {
      ...gone(["shell-a"]),
      error: "Access is denied.",
    };
    api.deleteAllChats
      .mockResolvedValueOnce({ state: "armed", count: 2 })
      .mockResolvedValueOnce(stopped);
    const onDeleted = vi.fn();
    render(<History onOpen={() => {}} onDeleted={onDeleted} />);
    await screen.findByText("Fix the build");
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    api.listChats.mockResolvedValue([WEEK]);
    await userEvent.click(
      await screen.findByRole("button", { name: "Delete all 2 chats?" }),
    );
    expect(await screen.findByText("Access is denied.")).toBeVisible();
    expect(onDeleted.mock.calls).toEqual([["shell-a"]]);
    expect(screen.getByRole("button", { name: "Delete all" })).toBeVisible();
    expect(screen.getByText("Plan a trip")).toBeVisible();
  });

  it("shows read-only CLI and cabin chats that open to look at, with no menu", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.listReadOnlyChats.mockResolvedValue([
      {
        id: "0198f2a4-7b1c-7d2e-9a3f-5c6d7e8f9a0b",
        title: "Sketch the harbor wall",
        updated: 0,
        source: "cli",
      },
      { id: "cabin-1", title: "Cabin thread", updated: at(2), source: "cabin" },
    ]);
    api.viewReadOnlyChat.mockResolvedValue({
      id: "0198f2a4-7b1c-7d2e-9a3f-5c6d7e8f9a0b",
      title: "Sketch the harbor wall",
      lines: [
        { role: "user", text: "Sketch the harbor wall" },
        { role: "thought", text: "", source: "redacted" },
        { role: "assistant", text: "Here is a sketch." },
      ],
      earlier: 0,
    });
    const onOpen = vi.fn();
    render(<History onOpen={onOpen} onDeleted={() => {}} />);
    const group = await screen.findByRole("region", {
      name: "Read only chats",
    });
    expect(within(group).getByText("Grok CLI · Read only")).toBeVisible();
    expect(within(group).getByText(/^Older chat · Read only · /)).toBeVisible();
    expect(
      within(group).queryByRole("button", { name: /^More for/ }),
    ).toBeNull();
    await userEvent.click(
      within(group).getByRole("button", { name: /^Sketch the harbor wall/ }),
    );
    const view = await screen.findByRole("region", {
      name: "Sketch the harbor wall (read only)",
    });
    expect(within(view).getByText("Here is a sketch.")).toBeVisible();
    expect(within(view).getByText("Some thinking was hidden")).toBeVisible();
    expect(api.viewReadOnlyChat).toHaveBeenCalledWith(
      "0198f2a4-7b1c-7d2e-9a3f-5c6d7e8f9a0b",
    );
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("lays each group out in a card grid, and an open transcript takes a whole row of it", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.listReadOnlyChats.mockResolvedValue([
      { id: "cli-1", title: "Sketch the harbor wall", updated: 0, source: "cli" },
      { id: "cli-2", title: "Old notes", updated: 0, source: "cli" },
    ]);
    api.viewReadOnlyChat.mockResolvedValue({ id: "cli-1", title: "Sketch the harbor wall", lines: [], earlier: 0 });
    render(
      <>
        <style>{stylesCss}</style>
        <History onOpen={() => {}} onDeleted={() => {}} />
      </>,
    );
    const row = await screen.findByRole("listitem", { name: "Sketch the harbor wall" });
    const other = screen.getByRole("listitem", { name: "Old notes" });
    const today = screen.getByRole("listitem", { name: TODAY.title });
    for (const item of [row, today]) {
      expect(getComputedStyle(item.parentElement!).display).toBe("grid");
      expect(getComputedStyle(item.parentElement!).getPropertyValue("--grid-min")).toBe("340px");
    }
    const toggle = within(row).getByRole("button", { name: /^Sketch the harbor wall/ });
    expect(getComputedStyle(row).gridColumnEnd).not.toBe("-1");
    await userEvent.click(toggle);
    await screen.findByRole("region", { name: "Sketch the harbor wall (read only)" });
    expect(getComputedStyle(row).gridColumnEnd).toBe("-1");
    expect(getComputedStyle(other).gridColumnEnd).not.toBe("-1");
    await userEvent.click(toggle);
    expect(getComputedStyle(row).gridColumnEnd).not.toBe("-1");
  });

  it("a search lists matching tool steps, and a click opens that chat", async () => {
    api.listChats.mockResolvedValue([TODAY]);
    api.searchChats.mockResolvedValue([]);
    api.searchSteps.mockResolvedValue([
      {
        chat: "shell-a",
        turn: 2,
        line: "Fix the build · turn 2 · write_file · allow",
      },
    ]);
    const onOpen = vi.fn();
    render(<History onOpen={onOpen} onDeleted={() => {}} />);
    await screen.findByText("Fix the build");
    await userEvent.type(
      screen.getByRole("searchbox", { name: "Search chats" }),
      "write notes",
    );
    await waitFor(() =>
      expect(api.searchSteps).toHaveBeenCalledWith("write notes"),
    );
    const steps = await screen.findByRole("region", { name: "Tool steps" });
    await userEvent.click(
      within(steps).getByRole("button", {
        name: "Fix the build · turn 2 · write_file · allow",
      }),
    );
    expect(onOpen).toHaveBeenCalledWith("shell-a");
    expect(screen.queryByText(HISTORY_NO_HITS)).toBeNull();
  });
});

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  workspace: "",
  workspacePath: "/home/user",
  approvals: "always",
  desktopControl: false,
  theme: "system",
  version: "3.1.0",
  summonHotkey: false,
  notifications: true,
  dockPanels: false,
  dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
};

/** Chat and History side by side, with the `deleted` state App.tsx keeps
 * between them. */
function ChatAndHistory() {
  const [deleted, setDeleted] = useState<{
    id: string;
    ids: string[];
    n: number;
  }>();
  return (
    <>
      <Chat onOpenSettings={() => {}} deleted={deleted} />
      <History
        onOpen={() => {}}
        onDeleted={(id) =>
          setDeleted((now) => ({
            id,
            ids: [...(now?.ids ?? []), id],
            n: (now?.n ?? 0) + 1,
          }))
        }
      />
    </>
  );
}

describe("Delete all and the open chat", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.listProjectNodes.mockResolvedValue([]);
    api.listReadOnlyChats.mockResolvedValue([]);
    api.searchSteps.mockResolvedValue([]);
    api.cancelDeleteAll.mockResolvedValue();
    tabDefaults();
    api.getSettings.mockResolvedValue(SETTINGS);
    api.quickChips.mockResolvedValue([]);
    api.slashHits.mockResolvedValue([]);
    api.helperQuestions.mockResolvedValue([]);
    for (const listen of [api.onChatEvent, api.onEventGap, api.onFileDrop]) {
      listen.mockResolvedValue(() => {});
    }
  });

  it("closes the open chat when it was the newest of several, not only when it was the last row", async () => {
    // The open chat is the newest, so History lists it first.
    api.getStartChat.mockResolvedValue({
      id: "shell-a",
      title: "Fix the build",
      lines: [
        { role: "user", text: "why does the build fail" },
        { role: "assistant", text: "A missing import." },
      ],
      earlier: 0,
    });
    api.listChats.mockResolvedValue([TODAY, WEEK, OLD]);
    api.deleteAllChats
      .mockResolvedValueOnce({ state: "armed", count: 3 })
      .mockResolvedValueOnce(gone(["shell-a", "shell-b", "shell-c"]));
    render(<ChatAndHistory />);
    expect(await screen.findByText("why does the build fail")).toBeVisible();
    await screen.findByRole("listitem", { name: "Fix the build" });
    await userEvent.click(screen.getByRole("button", { name: "Delete all" }));
    api.listChats.mockResolvedValue([]);
    await userEvent.click(
      await screen.findByRole("button", { name: "Delete all 3 chats?" }),
    );
    await waitFor(() =>
      expect(screen.queryByText("why does the build fail")).toBeNull(),
    );
    expect(screen.queryByText("A missing import.")).toBeNull();
  });

  it("hides epoch-0 dates, survives null IPC search results, and clears empty search", async () => {
    api.listChats.mockResolvedValue([row("zero-ts", "Hangout", 0)]);
    api.searchChats.mockResolvedValue(null as unknown as ChatRow[]);
    api.listReadOnlyChats.mockResolvedValue(null as unknown as ReadOnlyRow[]);
    api.searchSteps.mockResolvedValue(null as unknown as StepRow[]);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);

    const item = await screen.findByRole("listitem", { name: "Hangout" });
    expect(item).not.toHaveTextContent(/1969|1970/);

    await userEvent.type(screen.getByRole("searchbox", { name: "Search chats" }), "zzzznomatch");
    expect(await screen.findByText(HISTORY_NO_HITS)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(await screen.findByRole("listitem", { name: "Hangout" })).toBeVisible();
  });

  it("shows Try again when initial History load fails and recovers on click", async () => {
    api.listChats.mockRejectedValueOnce("history offline").mockResolvedValueOnce([row("r1", "Recovered chat", 1000)]);
    render(<History onOpen={() => {}} onDeleted={() => {}} />);
    expect(await screen.findByText(/history offline/)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("listitem", { name: "Recovered chat" })).toBeVisible();
  });

  it("virtualizes a long chat list so the DOM stays bounded and search still finds a row", async () => {
    const many = Array.from({ length: 60 }, (_, i) =>
      row(`chat-${i}`, i === 55 ? "Needle chat fifty-five" : `Chat number ${i}`, at(0, 9) - i * 60_000),
    );
    api.listChats.mockResolvedValue(many);
    api.searchChats.mockImplementation(async (q) =>
      many.filter((r) => r.title.toLowerCase().includes(q.toLowerCase())),
    );
    const { container } = render(<History onOpen={() => {}} onDeleted={() => {}} />);
    expect(await screen.findByText("Chat number 0")).toBeVisible();
    const mounted = container.querySelectorAll(".history-virtual .card.chat-row");
    expect(mounted.length).toBeGreaterThan(0);
    expect(mounted.length).toBeLessThan(60);
    expect(screen.queryByText("Needle chat fifty-five")).toBeNull();

    await userEvent.type(screen.getByRole("searchbox", { name: "Search chats" }), "Needle");
    await waitFor(() => {
      expect(api.searchChats).toHaveBeenCalled();
    });
    expect(await screen.findByRole("listitem", { name: "Needle chat fifty-five" })).toBeVisible();
  });
});
