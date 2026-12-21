import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  BoardActivity,
  BoardPick,
  BoardStartedCard,
  BoardWatchMark,
  BoardWatchSave,
  BoardWatchView,
} from "./api";

const api = vi.hoisted(() => ({
  boardWatchView: vi.fn<() => Promise<BoardWatchView>>(),
  boardWatchSave: vi.fn<(input: BoardWatchSave) => Promise<BoardWatchView>>(),
  boardWatchBoards: vi.fn<(provider: string, query: string) => Promise<BoardPick[]>>(),
  boardWatchMark: vi.fn<(input: BoardWatchMark) => Promise<BoardWatchView>>(),
}));

vi.mock("./api", () => api);

import {
  ACTIVITY_EMPTY,
  BOARD_WATCH_APPROVAL,
  BOARD_WATCH_DONE_NOTE,
  BOARD_WATCH_GITHUB_MINE,
  BOARD_WATCH_OBSIDIAN_MINE,
  BOARD_WATCH_OFF,
  BOARD_WATCH_TOGGLE,
  BoardWatchPanel,
} from "./BoardWatchPanel";

const CARD = "https://example.com/card-mine";
const BOARD = "collection://11111111-1111-1111-1111-111111111111";
const AT = 1_700_000_000_000;

function view(over: Partial<BoardWatchView> = {}): BoardWatchView {
  return {
    enabled: false,
    projectId: "proj-1",
    projectName: "Example",
    provider: "notion",
    boardId: "",
    mine: "",
    assigneeProperty: "Assigned",
    assigneeKind: "select",
    providers: ["notion"],
    activities: [],
    cards: [],
    ...over,
  };
}

function row(kind: string, detail: string, atMs: number, cardId = "card-mine", url = CARD): BoardActivity {
  return { atMs, kind, cardId, detail, url };
}

describe("BoardWatchPanel", () => {
  beforeEach(() => {
    api.boardWatchView.mockReset();
    api.boardWatchSave.mockReset();
    api.boardWatchBoards.mockReset();
    api.boardWatchMark.mockReset();
  });

  it("starts off, with no board and no activity", async () => {
    api.boardWatchView.mockResolvedValue(view());
    render(<BoardWatchPanel />);
    const toggle = await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(toggle).toHaveTextContent("Off");
    expect(screen.getByText(BOARD_WATCH_OFF)).toBeInTheDocument();
    expect(screen.getByText(BOARD_WATCH_APPROVAL)).toBeInTheDocument();
    expect(screen.getByLabelText("Board provider")).toHaveValue("notion");
    expect(screen.getByLabelText("Assignee column")).toHaveValue("Assigned");
    expect(screen.getByLabelText("Mine")).toHaveValue("");
    expect(screen.getByText(ACTIVITY_EMPTY)).toBeInTheDocument();
    expect(api.boardWatchSave).not.toHaveBeenCalled();
  });

  it("saves the Notion board and mine value while the toggle stays off", async () => {
    api.boardWatchView.mockResolvedValue(view());
    api.boardWatchBoards.mockResolvedValue([{ id: BOARD, title: "Example board" }]);
    api.boardWatchSave.mockResolvedValue(
      view({
        boardId: BOARD,
        mine: "Code",
        assigneeProperty: "Assigned",
        assigneeKind: "select",
      }),
    );
    render(<BoardWatchPanel />);
    await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    await userEvent.type(screen.getByLabelText("Find a board"), "Example");
    await userEvent.click(screen.getByRole("button", { name: "Load boards" }));
    expect(api.boardWatchBoards).toHaveBeenCalledWith("notion", "Example");
    await screen.findByRole("option", { name: "Example board" });
    await userEvent.selectOptions(screen.getByLabelText("Board"), BOARD);
    await userEvent.type(screen.getByLabelText("Mine"), "Code");
    await userEvent.click(screen.getByRole("button", { name: "Save board" }));
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenCalledWith({
        enabled: false,
        provider: "notion",
        boardId: BOARD,
        mine: "Code",
        assigneeProperty: "Assigned",
        assigneeKind: "select",
      });
    });
    expect(screen.getByRole("switch", { name: BOARD_WATCH_TOGGLE })).toHaveTextContent("Off");
  });

  it("turns polling on and off without dropping the saved board", async () => {
    const saved = view({ enabled: false, boardId: BOARD, mine: "Code" });
    api.boardWatchView.mockResolvedValue(saved);
    api.boardWatchSave.mockImplementation(async (input) => view({ ...saved, enabled: input.enabled }));
    render(<BoardWatchPanel />);
    const toggle = await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    expect(toggle).toHaveTextContent("Off");
    await userEvent.click(toggle);
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenLastCalledWith({
        enabled: true,
        provider: "notion",
        boardId: BOARD,
        mine: "Code",
        assigneeProperty: "Assigned",
        assigneeKind: "select",
      });
    });
    expect(screen.getByRole("switch", { name: BOARD_WATCH_TOGGLE })).toHaveTextContent("On");
    await userEvent.click(screen.getByRole("switch", { name: BOARD_WATCH_TOGGLE }));
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenLastCalledWith({
        enabled: false,
        provider: "notion",
        boardId: BOARD,
        mine: "Code",
        assigneeProperty: "Assigned",
        assigneeKind: "select",
      });
    });
    expect(screen.getByRole("switch", { name: BOARD_WATCH_TOGGLE })).toHaveTextContent("Off");
  });

  it("shows claimed, started, PR, done, blocked, and error lines with a time and a card link", async () => {
    api.boardWatchView.mockResolvedValue(
      view({
        enabled: true,
        boardId: BOARD,
        mine: "Code",
        activities: [
          row("claimed", "Card card-mine", AT),
          row("started", "session shell-board-1", AT + 1_000),
          row("pr", "https://example.com/pr/9", AT + 2_000),
          row("done", "shipped", AT + 3_000),
          row("blocked", "needs a decision", AT + 4_000, "card-other", "https://example.com/card-other"),
          row("error", "notion write failed", AT + 5_000),
        ],
      }),
    );
    render(<BoardWatchPanel />);
    await screen.findByText("Claimed");
    const items = screen.getAllByRole("listitem");
    expect(items.map((item) => item.textContent)).toEqual([
      expect.stringContaining("Error"),
      expect.stringContaining("Blocked"),
      expect.stringContaining("Done"),
      expect.stringContaining("PR opened"),
      expect.stringContaining("Started"),
      expect.stringContaining("Claimed"),
    ]);
    expect(items[0]).toHaveTextContent("notion write failed");
    expect(items[1]).toHaveTextContent("needs a decision");
    expect(items[2]).toHaveTextContent("shipped");
    expect(items[3]).toHaveTextContent("https://example.com/pr/9");
    expect(items[4]).toHaveTextContent("session shell-board-1");
    expect(items[5]).toHaveTextContent("Card card-mine");
    const links = screen.getAllByRole("link", { name: "card" });
    expect(links.map((link) => link.getAttribute("href"))).toEqual([
      CARD,
      "https://example.com/card-other",
      CARD,
      CARD,
      CARD,
      CARD,
    ]);
    expect(items[5].querySelector("time")).toHaveAttribute("dateTime", "2023-11-14T22:13:20.000Z");
  });

  it("marks a started card done from its row and says Done follows the button", async () => {
    const started: BoardStartedCard = {
      key: "notion\u001fcollection://board\u001fcard-mine",
      projectId: "proj-1",
      card: { id: "card-mine", title: "Fix login", url: CARD, assignee: "Code", status: "Ready" },
      session: "shell-board-1",
      prUrl: "https://github.com/acme/widgets/pull/7",
      closed: false,
    };
    const board = { enabled: true, boardId: BOARD, mine: "Code" };
    api.boardWatchView.mockResolvedValue(view({ ...board, cards: [started] }));
    api.boardWatchMark.mockResolvedValue(view({ ...board, activities: [row("done", "Fix login", AT)] }));
    render(<BoardWatchPanel />);
    const cards = await screen.findByRole("region", { name: "Started cards" });
    expect(within(cards).getByText(BOARD_WATCH_DONE_NOTE)).toBeInTheDocument();
    expect(within(cards).getByText("Fix login")).toBeInTheDocument();
    expect(within(cards).getByRole("link", { name: "card" })).toHaveAttribute("href", CARD);
    expect(within(cards).getByRole("link", { name: "PR" })).toHaveAttribute(
      "href",
      "https://github.com/acme/widgets/pull/7",
    );
    expect(within(cards).getByRole("button", { name: "Mark Fix login blocked" })).toBeEnabled();
    await userEvent.click(within(cards).getByRole("button", { name: "Mark Fix login done" }));
    expect(api.boardWatchMark).toHaveBeenCalledWith({
      projectId: "proj-1",
      cardId: "card-mine",
      state: "done",
    });
    await waitFor(() => expect(screen.queryByRole("region", { name: "Started cards" })).toBeNull());
    const log = screen.getByRole("region", { name: "Board watcher activity" });
    expect(within(log).getByRole("listitem")).toHaveTextContent("DoneFix login");
  });

  it("shows two watcher errors from the same poll as two lines", async () => {
    const warnings: string[] = [];
    const spy = vi.spyOn(console, "error").mockImplementation((...args: unknown[]) => {
      warnings.push(args.map(String).join(" "));
    });
    api.boardWatchView.mockResolvedValue(
      view({
        enabled: true,
        boardId: BOARD,
        mine: "Code",
        activities: [
          row("error", "Notion connector is not connected", AT, "", ""),
          row("error", "Save a GitHub token first.", AT, "", ""),
        ],
      }),
    );
    render(<BoardWatchPanel />);
    await screen.findByText("Save a GitHub token first.");
    spy.mockRestore();
    const items = screen.getAllByRole("listitem");
    expect(items.map((item) => item.querySelectorAll("span")[1]?.textContent)).toEqual([
      "Save a GitHub token first.",
      "Notion connector is not connected",
    ]);
    expect(warnings.filter((line) => line.includes("same key"))).toEqual([]);
  });

  it("saves a GitHub project when mine is an assignee or a label", async () => {
    api.boardWatchView.mockResolvedValue(view({ providers: ["notion", "github"] }));
    api.boardWatchBoards.mockResolvedValue([{ id: "project:acme/4", title: "Widget lane" }]);
    api.boardWatchSave.mockResolvedValue(
      view({
        provider: "github",
        boardId: "project:acme/4",
        mine: "Code",
        assigneeProperty: "assignee",
        assigneeKind: "assignee",
        providers: ["notion", "github"],
      }),
    );
    render(<BoardWatchPanel />);
    await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    await userEvent.selectOptions(screen.getByLabelText("Board provider"), "github");
    expect(screen.getByText(BOARD_WATCH_GITHUB_MINE)).toBeInTheDocument();
    expect(screen.getByLabelText("Assignee kind")).toHaveValue("assignee");
    await userEvent.type(screen.getByLabelText("Find a board"), "Wid");
    await userEvent.click(screen.getByRole("button", { name: "Load boards" }));
    expect(api.boardWatchBoards).toHaveBeenCalledWith("github", "Wid");
    await screen.findByRole("option", { name: "Widget lane" });
    await userEvent.selectOptions(screen.getByLabelText("Board"), "project:acme/4");
    await userEvent.type(screen.getByLabelText("Mine"), "Code");
    await userEvent.click(screen.getByRole("button", { name: "Save board" }));
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenCalledWith({
        enabled: false,
        provider: "github",
        boardId: "project:acme/4",
        mine: "Code",
        assigneeProperty: "assignee",
        assigneeKind: "assignee",
      });
    });
  });

  it("saves an Obsidian kanban file from a vault folder", async () => {
    const board = "/home/user/vault/Code.md";
    api.boardWatchView.mockResolvedValue(view({ providers: ["notion", "github", "obsidian"] }));
    api.boardWatchBoards.mockResolvedValue([{ id: board, title: "Code.md" }]);
    api.boardWatchSave.mockResolvedValue(
      view({
        provider: "obsidian",
        boardId: board,
        mine: "Code",
        assigneeProperty: "tag",
        assigneeKind: "tag",
        providers: ["notion", "github", "obsidian"],
      }),
    );
    render(<BoardWatchPanel />);
    await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    await userEvent.selectOptions(screen.getByLabelText("Board provider"), "obsidian");
    expect(screen.getByRole("option", { name: "Obsidian" })).toBeInTheDocument();
    expect(screen.getByText(BOARD_WATCH_OBSIDIAN_MINE)).toBeInTheDocument();
    expect(screen.getByLabelText("Assignee kind")).toHaveValue("tag");
    expect(screen.getByLabelText("Assignee kind")).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Find a board"), "/home/user/vault");
    await userEvent.click(screen.getByRole("button", { name: "Load boards" }));
    expect(api.boardWatchBoards).toHaveBeenCalledWith("obsidian", "/home/user/vault");
    await screen.findByRole("option", { name: "Code.md" });
    await userEvent.selectOptions(screen.getByLabelText("Board"), board);
    await userEvent.type(screen.getByLabelText("Mine"), "Code");
    await userEvent.click(screen.getByRole("button", { name: "Save board" }));
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenCalledWith({
        enabled: false,
        provider: "obsidian",
        boardId: board,
        mine: "Code",
        assigneeProperty: "tag",
        assigneeKind: "tag",
      });
    });
  });

  it("offers Try again when initial watcher load fails and recovers on retry", async () => {
    api.boardWatchView
      .mockRejectedValueOnce("board watcher offline")
      .mockResolvedValueOnce(view({ projectName: "My Repo" }));
    render(<BoardWatchPanel />);
    expect(await screen.findByRole("alert")).toHaveTextContent("board watcher offline");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("My Repo")).toBeInTheDocument();
  });

  it("clears boardId and loaded boards when switching provider", async () => {
    api.boardWatchView.mockResolvedValue(view({ boardId: BOARD, providers: ["notion", "github"] }));
    api.boardWatchBoards.mockResolvedValue([{ id: BOARD, title: "Old Notion board" }]);
    api.boardWatchSave.mockResolvedValue(
      view({ provider: "github", boardId: "", providers: ["notion", "github"] }),
    );
    render(<BoardWatchPanel />);
    await screen.findByRole("switch", { name: BOARD_WATCH_TOGGLE });
    await userEvent.click(screen.getByRole("button", { name: "Load boards" }));
    await screen.findByRole("option", { name: "Old Notion board" });

    await userEvent.selectOptions(screen.getByLabelText("Board provider"), "github");
    expect(screen.queryByRole("option", { name: "Old Notion board" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Save board" }));
    await waitFor(() => {
      expect(api.boardWatchSave).toHaveBeenCalledWith(
        expect.objectContaining({ provider: "github", boardId: "" }),
      );
    });
  });
});
