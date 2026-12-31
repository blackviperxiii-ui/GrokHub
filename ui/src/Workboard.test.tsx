import "@testing-library/jest-dom/vitest";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  BoardAct,
  BoardCard,
  BoardLane,
  BoardPage,
  BoardResume,
  BoardWork,
  PlaybookPage,
  WorkLogLine,
} from "./api";

const api = vi.hoisted(() => ({
  getWorkboard: vi.fn<() => Promise<BoardPage>>(),
  workboardStamp: vi.fn<() => Promise<number>>(),
  workboardLog: vi.fn<(id: string) => Promise<WorkLogLine[]>>(),
  workboardAdd: vi.fn<(title: string, detail: string) => Promise<BoardPage>>(),
  workboardAct: vi.fn<(id: string, act: BoardAct) => Promise<BoardPage>>(),
  workboardWork: vi.fn<(id: string) => Promise<BoardWork>>(),
  workboardResume:
    vi.fn<(id: string, conversationId: string) => Promise<BoardResume>>(),
  workboardDeleteArchived: vi.fn<(days: number) => Promise<BoardPage>>(),
  workboardSweepUndo: vi.fn<() => Promise<BoardPage>>(),
  workboardSweepDismiss: vi.fn<() => Promise<BoardPage>>(),
  workboardPlaybook:
    vi.fn<(id: string, playbook: string, name: string) => Promise<BoardWork>>(),
  workboardRecur: vi.fn<(id: string, choice: number) => Promise<BoardPage>>(),
  workboardSay: vi.fn(),
  workflowAttach: vi.fn(),
  workflowTemplates: vi.fn(),
  sendChat: vi.fn(),
  cancelChat: vi.fn(),
  loadChat: vi.fn(),
  onChatEvent: vi.fn(),
  getPlaybooks: vi.fn<() => Promise<PlaybookPage>>(),
  getSessionsBoard: vi.fn(),
  sessionsBoardStamp: vi.fn(),
  sessionsBoardPin: vi.fn(),
  sessionsBoardReshape: vi.fn(),
  RECUR_CHOICES: [
    "Every day at 9 AM",
    "Every weekday at 9 AM",
    "Every day at 6 PM",
  ],
}));

vi.mock("./api", () => api);
vi.mock("./Chat", () => ({ newConversationId: () => "shell-new" }));
vi.mock("./SessionsBoard", () => ({
  SessionsBoard: () => <div aria-label="Sessions board">Sessions stub</div>,
}));

import { editorCloseHandlers, editorDirtyPath, isEditorDirty, resetEditorDirtyForTests } from "./features/unsaved/editorDirty";
import {
  BOARD_EMPTY,
  STAMP_EVERY_MS,
  Workboard,
  olderCount,
} from "./Workboard";

const LABELS: Record<BoardLane, string> = {
  followUp: "Follow up",
  todo: "Todo",
  doing: "Doing",
  blocked: "Needs Attention",
  done: "Done",
};

function card(over: Partial<BoardCard> = {}): BoardCard {
  return {
    id: "w-1",
    title: "Write release notes",
    detail: "",
    notes: "",
    priority: "",
    fresh: false,
    report: "",
    result: "",
    owner: "You",
    kind: null,
    leftOff: null,
    steps: [],
    checkpoint: null,
    progress: [0, 4],
    canResume: false,
    running: false,
    chat: null,
    updatedMs: 0,
    archivedMs: 0,
    queued: null,
    flow: null,
    userSteps: false,
    stepsText: "",
    dueAt: null,
    ...over,
  };
}

function board(
  cards: Partial<Record<BoardLane, BoardCard[]>>,
  archived: BoardCard[] = [],
  stamp = 1,
): BoardPage {
  return {
    columns: (Object.keys(LABELS) as BoardLane[]).map((lane) => ({
      lane,
      label: LABELS[lane],
      cards: cards[lane] ?? [],
    })),
    archived,
    stamp,
    swept: null,
    queueNote: null,
  };
}

const TODO = board({
  todo: [card()],
  doing: [card({ id: "w-2", title: "Fix the build" })],
});
const MOVED = board({
  doing: [card({ id: "w-2", title: "Fix the build" }), card()],
});

const PAUSED = card({
  id: "p1",
  title: "Port the lexer",
  owner: "Agent",
  kind: "Background",
  leftOff: "Finish the lexer",
  canResume: true,
  chat: "chat-p1",
  progress: [1, 3],
  steps: [
    { text: "Read the spec", status: "done" },
    { text: "Write the lexer", status: "doing" },
    { text: "Test it", status: "planned" },
  ],
  checkpoint: {
    goal: "Parse .tsa files",
    next: "Finish the lexer",
    blocker: "Which grammar?",
    refs: [],
  },
});

function column(name: string) {
  return screen.getByRole("region", { name });
}

function inCard(name: string) {
  return within(screen.getByRole("listitem", { name }));
}

async function openMore(cardName: string) {
  await userEvent.click(inCard(cardName).getByRole("button", { name: "More" }));
  return within(screen.getByRole("menu", { name: "More actions" }));
}

/** The page's own note line. A drag adds a screen-reader live region that also has role status. */
function statusNote() {
  const note = screen.getAllByRole("status").find((el) => el.tagName === "P");
  if (!note) throw new Error("no status note on the page");
  return note;
}

function findStatusNote() {
  return waitFor(statusNote);
}

/** Lane names, top to bottom, and the titles of the cards in one lane. */
function laneTitles(name: string): string[] {
  return within(column(name))
    .queryAllByRole("listitem")
    .map((li) => li.getAttribute("aria-label") ?? "");
}

/** jsdom has no layout, so lay the board out by hand: lanes side by side,
 * cards stacked inside them. */
function layoutBoard() {
  return vi
    .spyOn(HTMLElement.prototype, "getBoundingClientRect")
    .mockImplementation(function (this: HTMLElement) {
      let box = { left: 0, top: 0, width: 0, height: 0 };
      const lane = this.closest("section.board-column");
      if (lane) {
        const across = Array.from(lane.parentElement?.children ?? []).indexOf(lane);
        if (this === lane) box = { left: across * 300, top: 0, width: 280, height: 900 };
        else if (this.matches("li.board-card")) {
          const down = Array.from(this.parentElement?.children ?? []).indexOf(this);
          box = { left: across * 300 + 10, top: 60 + down * 120, width: 260, height: 100 };
        }
      }
      return {
        ...box,
        x: box.left,
        y: box.top,
        right: box.left + box.width,
        bottom: box.top + box.height,
        toJSON: () => ({}),
      } as DOMRect;
    });
}

function centerOf(el: Element) {
  const box = el.getBoundingClientRect();
  return { clientX: box.left + box.width / 2, clientY: box.top + box.height / 2 };
}

/** Drag a card with the mouse and let go at `to`, found once the drag is live. */
async function mouseDrag(source: HTMLElement, to: () => { clientX: number; clientY: number }) {
  const from = centerOf(source);
  fireEvent.mouseDown(source, { button: 0, ...from });
  fireEvent.mouseMove(document, { clientX: from.clientX + 10, clientY: from.clientY + 10 });
  await screen.findByRole("region", { name: "Follow up" });
  fireEvent.mouseMove(document, to());
  fireEvent.mouseUp(document, to());
  await settleClick();
}

/** After a mouse drag the sensor swallows clicks for 50 ms; wait that out so
 * the next test's first click lands. */
function settleClick() {
  return act(() => new Promise<void>((done) => setTimeout(done, 60)));
}

/** What the backend does with a place or move, enough to see where a card lands. */
function applyAct(page: BoardPage, id: string, what: BoardAct): BoardPage {
  if (what.kind !== "place" && what.kind !== "move") return page;
  const moved = page.columns.flatMap((c) => c.cards).find((c) => c.id === id);
  if (!moved) return page;
  return {
    ...page,
    columns: page.columns.map((col) => {
      const rest = col.cards.filter((c) => c.id !== id);
      if (col.lane !== what.to) return { ...col, cards: rest };
      const at = what.kind === "place" && what.before ? rest.findIndex((c) => c.id === what.before) : -1;
      rest.splice(at < 0 ? rest.length : at, 0, moved);
      return { ...col, cards: rest };
    }),
  };
}

describe("Workboard", () => {
  beforeEach(() => {
    for (const fn of Object.values(api))
      if (typeof fn === "function") fn.mockReset();
    api.workboardStamp.mockResolvedValue(1);
    api.loadChat.mockResolvedValue({ id: "", title: "", lines: [], earlier: 0 });
    api.onChatEvent.mockResolvedValue(() => {});
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("defaults to Cards and can open the Sessions tab without losing Cards", async () => {
    api.getWorkboard.mockResolvedValue(board({}));
    render(<Workboard onWork={() => {}} />);
    expect(await screen.findByRole("tab", { name: "Cards" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("button", { name: "Add card" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("tab", { name: "Sessions" }));
    expect(screen.getByLabelText("Sessions board")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add card" })).toBeNull();
    await userEvent.click(screen.getByRole("tab", { name: "Cards" }));
    expect(await screen.findByRole("button", { name: "Add card" })).toBeInTheDocument();
  });

  it("moves Board kind with Arrow / Home / End", async () => {
    api.getWorkboard.mockResolvedValue(board({}));
    render(<Workboard onWork={() => {}} />);
    const cards = await screen.findByRole("tab", { name: "Cards" });
    const sessions = screen.getByRole("tab", { name: "Sessions" });
    cards.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(sessions).toHaveAttribute("aria-selected", "true");
    expect(sessions).toHaveFocus();
    expect(screen.getByLabelText("Sessions board")).toBeInTheDocument();
    await userEvent.keyboard("{Home}");
    expect(cards).toHaveAttribute("aria-selected", "true");
    expect(cards).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(sessions).toHaveAttribute("aria-selected", "true");
  });

  it("says what to do on an empty board, and adds a card to Todo", async () => {
    api.getWorkboard.mockResolvedValue(board({}));
    api.workboardAdd.mockResolvedValue(board({ todo: [card()] }));
    render(<Workboard onWork={() => {}} />);
    expect(await screen.findByText(BOARD_EMPTY)).toBeVisible();

    await userEvent.type(
      screen.getByLabelText("Card title"),
      "Write release notes",
    );
    await userEvent.type(
      screen.getByLabelText("Card detail"),
      "for 3.6{Enter}",
    );
    expect(api.workboardAdd).toHaveBeenCalledWith(
      "Write release notes",
      "for 3.6",
    );
    expect(
      within(column("Todo")).getByText("Write release notes"),
    ).toBeVisible();
    expect(screen.getByLabelText("Card title")).toHaveValue("");
    expect(statusNote()).toHaveTextContent("Added to Todo.");
  });

  it("offers Attach again when the workflow fails after the add, and never adds twice", async () => {
    const mine = card({ id: "w-9", title: "Fix the build" });
    const other = card({ id: "w-8", title: "From the browser" });
    const added = { ...board({ todo: [other, mine] }), added: "w-9" };
    api.getWorkboard.mockResolvedValue(board({ todo: [other, mine] }));
    api.workboardAdd.mockResolvedValue(added);
    api.workflowTemplates.mockResolvedValue([
      { id: "code-change", name: "Code change", summary: "", vars: [], steps: [] },
    ]);
    api.workflowAttach.mockRejectedValueOnce("The workflow file is busy.");
    api.workflowAttach.mockResolvedValueOnce({});
    render(<Workboard onWork={() => {}} />);

    await userEvent.type(screen.getByLabelText("Card title"), "Fix the build");
    await userEvent.click(screen.getByRole("button", { name: "Add a workflow" }));
    await userEvent.selectOptions(
      await screen.findByRole("combobox", { name: "Workflow" }),
      "code-change",
    );
    await userEvent.click(screen.getByRole("button", { name: "Add card" }));

    expect(statusNote()).toHaveTextContent(
      "Added the card, but its workflow didn't start: The workflow file is busy.",
    );
    expect(screen.getByLabelText("Card title")).toHaveValue("");
    await userEvent.click(screen.getByRole("button", { name: "Attach again" }));

    expect(api.workboardAdd).toHaveBeenCalledTimes(1);
    expect(api.workflowAttach.mock.calls).toEqual([
      ["w-9", "code-change", {}],
      ["w-9", "code-change", {}],
    ]);
    expect(statusNote()).toHaveTextContent("Workflow attached.");
    expect(screen.queryByRole("button", { name: "Attach again" })).toBeNull();
  });

  it("drags a card from Todo onto a Doing card by pointer and lands above it", async () => {
    const review = card({ id: "w-4", title: "Review the patch" });
    const start = board({
      todo: [card()],
      doing: [card({ id: "w-2", title: "Fix the build" }), review],
    });
    api.getWorkboard.mockResolvedValue(start);
    api.workboardAct.mockImplementation(async (id, what) => applyAct(start, id, what));
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const item = await screen.findByRole("listitem", { name: "Write release notes" });
    // Follow up is empty, so it shows only while a card is dragged.
    expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull();

    await mouseDrag(item, () =>
      centerOf(screen.getByRole("listitem", { name: "Review the patch" })),
    );

    expect(api.workboardAct).toHaveBeenCalledTimes(1);
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", {
      kind: "place",
      to: "doing",
      before: "w-4",
    });
    await waitFor(() =>
      expect(laneTitles("Doing")).toEqual(["Fix the build", "Write release notes", "Review the patch"]),
    );
    expect(laneTitles("Todo")).toEqual([]);
    expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull();
  });

  it("drops a card on an empty stretch of another lane at its end", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardAct.mockImplementation(async (id, what) => applyAct(TODO, id, what));
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const item = await screen.findByRole("listitem", { name: "Write release notes" });

    await mouseDrag(item, () => {
      const lane = centerOf(column("Doing"));
      return { clientX: lane.clientX, clientY: 800 };
    });

    expect(api.workboardAct).toHaveBeenCalledTimes(1);
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", { kind: "move", to: "doing" });
    await waitFor(() => expect(laneTitles("Doing")).toEqual(["Fix the build", "Write release notes"]));
  });

  it("shows the placeholder, the drop line and the lane highlight in the deck's own marks while dragging", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const item = await screen.findByRole("listitem", { name: "Write release notes" });
    const target = screen.getByRole("listitem", { name: "Fix the build" });
    expect(item).not.toHaveAttribute("data-dragging");

    const from = centerOf(item);
    fireEvent.mouseDown(item, { button: 0, ...from });
    fireEvent.mouseMove(document, { clientX: from.clientX + 10, clientY: from.clientY + 10 });
    await screen.findByRole("region", { name: "Follow up" });
    fireEvent.mouseMove(document, centerOf(target));

    await waitFor(() => expect(target).toHaveAttribute("data-drop-above", "yes"));
    expect(item).toHaveAttribute("data-dragging", "yes");
    expect(column("Doing")).toHaveAttribute("data-over", "yes");
    expect(column("Doing")).toHaveAttribute("data-drop", "yes");
    expect(column("Todo")).not.toHaveAttribute("data-drop");
    expect(document.querySelector(".board-card-preview")).toHaveTextContent(
      "Write release notes",
    );

    fireEvent.mouseUp(document, centerOf(target));
    await settleClick();
    await waitFor(() => expect(item).not.toHaveAttribute("data-dragging"));
    expect(target).not.toHaveAttribute("data-drop-above");
  });

  it("opts the dragged Workboard card out of content-visibility: auto while dragging", async () => {
    const style = document.createElement("style");
    style.textContent = `
      .workboard.page-shell .card.board-card {
        content-visibility: auto;
        contain-intrinsic-size: auto 4.5rem;
      }
      .workboard.page-shell .card.board-card[data-dragging="yes"] {
        content-visibility: visible;
      }
    `;
    document.head.appendChild(style);
    try {
      api.getWorkboard.mockResolvedValue(TODO);
      layoutBoard();
      render(<Workboard onWork={() => {}} />);
      // Query by class: content-visibility:auto can drop skipped rows from the a11y tree in jsdom.
      await waitFor(() => expect(document.querySelector(".card.board-card")).toBeTruthy());
      const item = document.querySelector(".card.board-card") as HTMLElement;
      expect(getComputedStyle(item).contentVisibility).toBe("auto");

      const from = centerOf(item);
      fireEvent.mouseDown(item, { button: 0, ...from });
      fireEvent.mouseMove(document, { clientX: from.clientX + 10, clientY: from.clientY + 10 });
      await screen.findByRole("region", { name: "Follow up" });
      await waitFor(() => expect(item).toHaveAttribute("data-dragging", "yes"));
      expect(getComputedStyle(item).contentVisibility).toBe("visible");
      expect(getComputedStyle(item).contentVisibility).not.toBe("auto");

      fireEvent.mouseUp(document, from);
      await settleClick();
    } finally {
      style.remove();
    }
  });

  it("a drop on the card's own lane does nothing", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const item = await screen.findByRole("listitem", { name: "Write release notes" });
    await mouseDrag(item, () => {
      const lane = centerOf(column("Todo"));
      return { clientX: lane.clientX, clientY: 800 };
    });
    expect(api.workboardAct).not.toHaveBeenCalled();
    expect(laneTitles("Todo")).toEqual(["Write release notes"]);
  });

  it("does not start a drag from a press in a text field", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    const more = await openMore("Write release notes");
    await userEvent.click(more.getByRole("menuitem", { name: "Edit" }));
    const item = screen.getByRole("listitem", { name: "Write release notes" });
    const field = within(item).getByRole("textbox", { name: "Title" });
    const from = centerOf(item);
    fireEvent.mouseDown(field, { button: 0, ...from });
    fireEvent.mouseMove(document, { clientX: from.clientX + 20, clientY: from.clientY + 20 });
    expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull();
    expect(item).not.toHaveAttribute("data-dragging");
  });

  it("moves a card to Doing from the keyboard: Space, arrow keys, Space", async () => {
    const review = card({ id: "w-4", title: "Review the patch" });
    const start = board({
      todo: [card()],
      doing: [card({ id: "w-2", title: "Fix the build" }), review],
    });
    api.getWorkboard.mockResolvedValue(start);
    api.workboardAct.mockImplementation(async (id, what) => applyAct(start, id, what));
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    expect(await screen.findByText(/focus its Drag card button and press Space/)).toBeVisible();
    const grip = inCard("Write release notes").getByRole("button", { name: "Drag card" });
    expect(grip).toHaveAttribute("aria-roledescription", "draggable");
    grip.focus();

    await userEvent.keyboard(" ");
    expect(await screen.findByRole("region", { name: "Follow up" })).toBeVisible();
    expect(screen.getByRole("listitem", { name: "Write release notes" })).toHaveAttribute(
      "data-dragging",
      "yes",
    );
    // Spots in order: Todo's end, then each Doing card, then Doing's end.
    await userEvent.keyboard("{ArrowDown}{ArrowDown}");
    const above = screen.getByRole("listitem", { name: "Fix the build" });
    await waitFor(() => expect(above).toHaveAttribute("data-drop-above", "yes"));
    expect(column("Doing")).toHaveAttribute("data-over", "yes");
    await userEvent.keyboard("{ArrowDown}");
    await waitFor(() =>
      expect(screen.getByRole("listitem", { name: "Review the patch" })).toHaveAttribute(
        "data-drop-above",
        "yes",
      ),
    );
    await userEvent.keyboard(" ");

    expect(api.workboardAct).toHaveBeenCalledTimes(1);
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", {
      kind: "place",
      to: "doing",
      before: "w-4",
    });
    await waitFor(() =>
      expect(laneTitles("Doing")).toEqual(["Fix the build", "Write release notes", "Review the patch"]),
    );
    expect(laneTitles("Todo")).toEqual([]);
  });

  it("Escape cancels a keyboard move and the card stays", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const grip = (await screen.findAllByRole("button", { name: "Drag card" }))[0];
    grip.focus();
    await userEvent.keyboard(" {ArrowDown}{ArrowDown}{Escape}");
    await waitFor(() => expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull());
    expect(api.workboardAct).not.toHaveBeenCalled();
    expect(laneTitles("Todo")).toEqual(["Write release notes"]);
  });

  it("the drag preview lifts under normal motion and stays flat under either reduce-motion setting", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardAct.mockImplementation(async (id, what) => applyAct(TODO, id, what));
    layoutBoard();
    const preview = async () => {
      const grip = (await screen.findAllByRole("button", { name: "Drag card" }))[0];
      grip.focus();
      await userEvent.keyboard(" ");
      const el = await waitFor(() => {
        const found = document.querySelector<HTMLElement>(".board-card-preview");
        expect(found).not.toBeNull();
        return found!;
      });
      return { el, grip };
    };

    document.documentElement.dataset.reduceMotion = "false";
    const normal = render(<Workboard onWork={() => {}} />);
    const lifted = await preview();
    expect(lifted.el.dataset.motion).toBe("lift");
    expect(lifted.el.style.transform).toBe("scale(1.02)");
    await userEvent.keyboard("{Escape}");
    normal.unmount();

    document.documentElement.dataset.reduceMotion = "true";
    try {
      render(<Workboard onWork={() => {}} />);
      const flat = await preview();
      expect(flat.el.dataset.motion).toBe("still");
      expect(flat.el.style.transform).toBe("");
      await userEvent.keyboard("{ArrowDown}{ArrowDown} ");
      expect(api.workboardAct).toHaveBeenCalledWith("w-1", { kind: "place", to: "doing", before: "w-2" });
      await waitFor(() => expect(laneTitles("Doing")).toEqual(["Write release notes", "Fix the build"]));
      expect(document.querySelector(".board-card-preview")).toBeNull();
    } finally {
      delete document.documentElement.dataset.reduceMotion;
    }
  });

  it("honors the OS reduce-motion setting too", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    layoutBoard();
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(prefers-reduced-motion: reduce)",
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
    try {
      render(<Workboard onWork={() => {}} />);
      const grip = (await screen.findAllByRole("button", { name: "Drag card" }))[0];
      grip.focus();
      await userEvent.keyboard(" ");
      const el = await waitFor(() => {
        const found = document.querySelector<HTMLElement>(".board-card-preview");
        expect(found).not.toBeNull();
        return found!;
      });
      expect(el.dataset.motion).toBe("still");
      expect(el.style.transform).toBe("");
      await userEvent.keyboard("{Escape}");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("moves a card from the keyboard with the More menu", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardAct.mockResolvedValue(MOVED);
    render(<Workboard onWork={() => {}} />);
    const more = await screen.findAllByRole("button", { name: "More" });
    more[0].focus();
    await userEvent.keyboard("{Enter}");

    const menu = screen.getByRole("menu", { name: "More actions" });
    expect(within(menu).getByRole("menuitem", { name: "Add notes" })).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}{ArrowDown}{ArrowDown}");
    expect(within(menu).getByRole("menuitem", { name: "Move to Doing" })).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(within(menu).getByRole("menuitem", { name: "Move to Follow up" })).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(within(menu).getByRole("menuitem", { name: "Move to Doing" })).toHaveFocus();
    await userEvent.keyboard("{Enter}");

    expect(api.workboardAct).toHaveBeenCalledWith("w-1", {
      kind: "move",
      to: "doing",
    });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(
      await within(column("Doing")).findByText("Write release notes"),
    ).toBeVisible();
  });

  it("Escape closes the More menu without moving", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    render(<Workboard onWork={() => {}} />);
    const more = (await screen.findAllByRole("button", { name: "More" }))[0];
    await userEvent.click(more);
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(more).toHaveFocus();
    expect(api.workboardAct).not.toHaveBeenCalled();
  });

  it("Work fills the chat box with the card's prompt and sends nothing", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardWork.mockResolvedValue({
      prompt:
        "Work on this workboard card: Write release notes\n\nWhen it is done, say so in one line.",
      page: MOVED,
    });
    const onWork = vi.fn();
    render(<Workboard onWork={onWork} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    await userEvent.click(
      inCard("Write release notes").getByRole("button", { name: "Work" }),
    );

    expect(api.workboardWork).toHaveBeenCalledWith("w-1");
    expect(onWork).toHaveBeenCalledWith(
      "Work on this workboard card: Write release notes\n\nWhen it is done, say so in one line.",
    );
    expect(onWork).toHaveBeenCalledTimes(1);
    expect(
      within(column("Doing")).getByText("Write release notes"),
    ).toBeVisible();
    expect(api.workboardAct).not.toHaveBeenCalled();
  });

  it("a done card has no Work button", async () => {
    api.getWorkboard.mockResolvedValue(board({ done: [card()] }));
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    expect(
      inCard("Write release notes").queryByRole("button", { name: "Work" }),
    ).toBeNull();
    const more = await openMore("Write release notes");
    expect(more.getByRole("menuitem", { name: "Edit" })).toBeVisible();
  });

  it("asks before deleting, and Keep leaves the card", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardAct.mockResolvedValue(
      board({ doing: [card({ id: "w-2", title: "Fix the build" })] }),
    );
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    const moreFirst = await openMore("Write release notes");
    await userEvent.click(moreFirst.getByRole("menuitem", { name: "Delete" }));
    expect(api.workboardAct).not.toHaveBeenCalled();
    const ask = inCard("Write release notes").getByRole("group", {
      name: "Delete this card?",
    });
    expect(within(ask).getByText("Delete this card for good?")).toBeVisible();

    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(api.workboardAct).not.toHaveBeenCalled();

    const moreSecond = await openMore("Write release notes");
    await userEvent.click(moreSecond.getByRole("menuitem", { name: "Delete" }));
    await userEvent.click(
      inCard("Write release notes").getByRole("button", {
        name: "Delete card",
      }),
    );
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", { kind: "delete" });
    expect(
      screen.queryByRole("listitem", { name: "Write release notes" }),
    ).toBeNull();
    expect(statusNote()).toHaveTextContent(
      "Deleted Write release notes.",
    );
  });

  describe("unsaved card edits", () => {
    beforeEach(() => resetEditorDirtyForTests());

    async function openMenuItem(name: string) {
      const more = await openMore("Write release notes");
      await userEvent.click(more.getByRole("menuitem", { name }));
    }

    it("notes are marked once typed, and the close prompt saves them or says why not", async () => {
      api.getWorkboard.mockResolvedValue(TODO);
      render(<Workboard onWork={() => {}} />);
      await screen.findByRole("listitem", { name: "Write release notes" });
      await openMenuItem("Add notes");
      await userEvent.type(screen.getByLabelText("Notes for the agent"), "  ");
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(screen.getByLabelText("Notes for the agent"), "Be brief");
      expect(editorDirtyPath()).toBe("Card Write release notes");
      api.workboardAct.mockRejectedValueOnce(new Error("board file is locked")).mockResolvedValueOnce(TODO);
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("board file is locked"));
      expect(isEditorDirty()).toBe(true);
      await act(() => editorCloseHandlers()!.save());
      expect(api.workboardAct).toHaveBeenLastCalledWith("w-1", { kind: "notes", notes: "  Be brief" });
      expect(isEditorDirty()).toBe(false);
      expect(screen.queryByLabelText("Notes for the agent")).toBeNull();
    });

    it("a title edit is marked until Cancel, and Discard drops it", async () => {
      api.getWorkboard.mockResolvedValue(TODO);
      render(<Workboard onWork={() => {}} />);
      await screen.findByRole("listitem", { name: "Write release notes" });
      for (const drop of ["Cancel", "Discard"]) {
        await openMenuItem("Edit");
        expect(isEditorDirty()).toBe(false);
        await userEvent.type(screen.getByLabelText("Title"), " today");
        expect(isEditorDirty()).toBe(true);
        if (drop === "Cancel") await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
        else act(() => editorCloseHandlers()!.discard());
        expect(isEditorDirty()).toBe(false);
        expect(screen.queryByLabelText("Title")).toBeNull();
      }
      expect(api.workboardAct).not.toHaveBeenCalled();
    });

    it("the prompt won't save a card with no title, and says so", async () => {
      api.getWorkboard.mockResolvedValue(TODO);
      render(<Workboard onWork={() => {}} />);
      await screen.findByRole("listitem", { name: "Write release notes" });
      await openMenuItem("Edit");
      await userEvent.clear(screen.getByLabelText("Title"));
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(screen.getByLabelText("Detail"), "more");
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("Give the card a title first."));
      expect(api.workboardAct).not.toHaveBeenCalled();
    });
  });

  it("saves notes for the agent and shows the confirmation note on that card", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardAct.mockResolvedValue(
      board({
        todo: [card({ notes: "Use the fragments" })],
        doing: [card({ id: "w-2", title: "Fix the build" })],
      }),
    );
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    const more = await openMore("Write release notes");
    await userEvent.click(more.getByRole("menuitem", { name: "Add notes" }));
    await userEvent.type(
      screen.getByLabelText("Notes for the agent"),
      "Use the fragments",
    );
    await userEvent.click(screen.getByRole("button", { name: "Save notes" }));
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", {
      kind: "notes",
      notes: "Use the fragments",
    });
    const targetCard = inCard("Write release notes");
    expect(targetCard.getByText("Notes: Use the fragments")).toBeVisible();
    expect(targetCard.getByRole("status")).toHaveTextContent(
      "Notes saved. Work hands them to the chat.",
    );
    const moreAfter = await openMore("Write release notes");
    expect(moreAfter.getByRole("menuitem", { name: "Edit notes" })).toBeVisible();
  });

  it("shows archived cards on the toggle and restores one", async () => {
    api.getWorkboard.mockResolvedValue(
      board({ todo: [card()] }, [card({ id: "w-5", title: "Old idea" })]),
    );
    api.workboardAct.mockResolvedValue(
      board({ todo: [card(), card({ id: "w-5", title: "Old idea" })] }),
    );
    render(<Workboard onWork={() => {}} />);
    const toggle = await screen.findByRole("button", { name: "Archived (1)" });
    expect(screen.queryByRole("list", { name: "Archived cards" })).toBeNull();
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    const archived = screen.getByRole("list", { name: "Archived cards" });
    await userEvent.click(
      within(archived).getByRole("button", { name: "Restore" }),
    );
    expect(api.workboardAct).toHaveBeenCalledWith("w-5", { kind: "restore" });
    expect(within(column("Todo")).getByText("Old idea")).toBeVisible();
  });

  it("finds archived cards, newest first as the file sends them, and shows when each was archived", async () => {
    const now = Date.now();
    const day = 86_400_000;
    api.getWorkboard.mockResolvedValue(
      board({ todo: [card()] }, [
        card({ id: "a1", title: "Router notes", archivedMs: now - 2 * day }),
        card({ id: "a2", title: "Sort photos", archivedMs: now - 40 * day }),
      ]),
    );
    render(<Workboard onWork={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "Archived (2)" }),
    );
    const list = screen.getByRole("list", { name: "Archived cards" });
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((li) => li.getAttribute("aria-label")),
    ).toEqual(["Router notes", "Sort photos"]);
    expect(within(list).getByText("Archived 2d ago")).toBeVisible();
    await userEvent.type(
      screen.getByLabelText("Find an archived card"),
      "PHOTO",
    );
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((li) => li.getAttribute("aria-label")),
    ).toEqual(["Sort photos"]);
    await userEvent.clear(screen.getByLabelText("Find an archived card"));
    await userEvent.type(
      screen.getByLabelText("Find an archived card"),
      "nothing like it",
    );
    expect(screen.getByText("No archived card matches.")).toBeVisible();
  });

  it("bulk deletes archived cards only after a confirm that shows the count", async () => {
    const now = Date.now();
    const day = 86_400_000;
    const archived = [
      card({ id: "a1", title: "New", archivedMs: now - day }),
      card({ id: "a2", title: "Mid", archivedMs: now - 45 * day }),
      card({ id: "a3", title: "Old", archivedMs: now - 95 * day }),
    ];
    expect(olderCount(archived, 0, now)).toBe(3);
    expect(olderCount(archived, 30, now)).toBe(2);
    expect(olderCount(archived, 90, now)).toBe(1);
    api.getWorkboard.mockResolvedValue(board({ todo: [card()] }, archived));
    api.workboardDeleteArchived.mockResolvedValue(
      board({ todo: [card()] }, [archived[0]]),
    );
    render(<Workboard onWork={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: "Archived (3)" }),
    );
    const bulk = screen.getByRole("group", { name: "Delete archived" });
    expect(
      within(bulk)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual([
      "Delete all archived",
      "Delete archived older than 30 days",
      "Delete archived older than 90 days",
    ]);

    await userEvent.click(
      within(bulk).getByRole("button", { name: "Delete all archived" }),
    );
    let ask = screen.getByRole("group", { name: "Delete archived cards?" });
    expect(
      within(ask).getByText("Delete 3 archived cards and their logs for good?"),
    ).toBeVisible();
    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(api.workboardDeleteArchived).not.toHaveBeenCalled();

    await userEvent.click(
      screen.getByRole("button", {
        name: "Delete archived older than 30 days",
      }),
    );
    ask = screen.getByRole("group", { name: "Delete archived cards?" });
    expect(
      within(ask).getByText("Delete 2 archived cards and their logs for good?"),
    ).toBeVisible();
    await userEvent.click(
      within(ask).getByRole("button", { name: "Delete 2" }),
    );
    expect(api.workboardDeleteArchived).toHaveBeenCalledWith(30);
    expect(screen.getByRole("button", { name: "Archived (1)" })).toBeVisible();
    expect(
      within(column("Todo")).getByText("Write release notes"),
    ).toBeVisible();
    expect(statusNote()).toHaveTextContent(
      "Deleted 2 archived cards.",
    );
  });

  it("hands the sweep's notice to the Notifications menu instead of a banner", async () => {
    const swept = {
      ...board({}, [card({ id: "a1", title: "Old run", archivedMs: 5 })]),
    };
    swept.swept = { text: "Archived 1 finished card", ids: ["a1"], at: 5 };
    api.getWorkboard.mockResolvedValue(swept);
    const onSwept = vi.fn();
    render(<Workboard onWork={() => {}} onSwept={onSwept} />);
    await waitFor(() => expect(onSwept).toHaveBeenCalledWith(swept.swept));
    expect(screen.queryByRole("group", { name: "Tidy" })).toBeNull();
    expect(screen.queryByText("Archived 1 finished card")).toBeNull();
  });

  it("shows the error and the file's state when a change fails", async () => {
    api.getWorkboard
      .mockResolvedValueOnce(TODO)
      .mockResolvedValueOnce(
        board({ doing: [card({ id: "w-2", title: "Fix the build" })] }),
      );
    api.workboardAct.mockRejectedValue(
      "That card is gone. The page now shows what is left.",
    );
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write release notes" });
    const more = await openMore("Write release notes");
    await userEvent.click(more.getByRole("menuitem", { name: "Archive" }));
    expect(await findStatusNote()).toHaveTextContent(
      "That card is gone. The page now shows what is left.",
    );
    expect(
      screen.queryByRole("listitem", { name: "Write release notes" }),
    ).toBeNull();
  });

  it("shows a board file it can't read as an error", async () => {
    api.getWorkboard.mockRejectedValue(
      "workboard.json: expected value at line 1 column 3",
    );
    render(<Workboard onWork={() => {}} />);
    expect(await findStatusNote()).toHaveTextContent(
      "workboard.json: expected value",
    );
    expect(screen.queryByText(BOARD_EMPTY)).toBeNull();
  });

  it("shows each card's badge, left off and progress", async () => {
    api.getWorkboard.mockResolvedValue(
      board({ todo: [card()], blocked: [PAUSED] }),
    );
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("region", { name: "Todo" });
    for (const name of ["Todo", "Doing", "Needs Attention", "Done"])
      expect(within(column(name)).getByRole("heading")).toBeVisible();
    const paused = inCard("Port the lexer");
    expect(paused.getByText("Agent")).toBeVisible();
    expect(paused.getByText("Background")).toBeVisible();
    expect(paused.getByText(/Left off: Finish the lexer/)).toBeVisible();
    expect(paused.getByRole("img", { name: "1 of 3" })).toBeInTheDocument();
    expect(inCard("Write release notes").getByText("You")).toBeVisible();
  });

  it("shows a background run's result on its card, with no chat to send it to", async () => {
    api.getWorkboard.mockResolvedValue(
      board({ done: [card({ id: "w-9", title: "Check disk", result: "Disk at 91% on /home." })] }),
    );
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("region", { name: "Done" });
    const done = inCard("Check disk");
    expect(done.getByText("Result")).toBeVisible();
    expect(done.getByText("Disk at 91% on /home.")).toBeVisible();
    expect(done.queryByRole("button", { name: /send to chat/i })).toBeNull();
    expect(inCard("Check disk").queryByText("Latest report")).toBeNull();
  });

  it("opens a card to its steps and where it left off, and reads the log only when asked", async () => {
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    api.workboardLog.mockResolvedValue([
      { at: Date.now(), kind: "step", text: "Wrote the reader" },
    ]);
    render(<Workboard onWork={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    const open = inCard("Port the lexer");
    const steps = within(
      open.getByRole("list", { name: "Steps" }),
    ).getAllByRole("listitem");
    expect(steps.map((s) => s.textContent)).toEqual([
      "✓ Read the spec (done)",
      "→ Write the lexer (doing)",
      "· Test it (planned)",
    ]);
    expect(open.getByText("Which grammar?")).toBeVisible();
    expect(api.workboardLog).not.toHaveBeenCalled();

    await userEvent.click(open.getByRole("button", { name: "Log" }));
    expect(api.workboardLog).toHaveBeenCalledWith("p1");
    expect(
      await open.findByText("just now · step · Wrote the reader"),
    ).toBeVisible();
    await userEvent.click(open.getByRole("button", { name: "Log" }));
    expect(open.queryByText("just now · step · Wrote the reader")).toBeNull();
  });

  it("Resume calls the resume command and hands the resume block to the chat", async () => {
    const mine = { ...PAUSED, chat: "shell-p1" };
    api.getWorkboard.mockResolvedValue(board({ blocked: [mine] }));
    api.workboardResume.mockResolvedValue({
      conversationId: "shell-p1",
      prompt: "Resume the work card",
      background: false,
      page: board({ blocked: [mine] }),
    });
    const onResume = vi.fn();
    render(<Workboard onWork={() => {}} onResume={onResume} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(api.workboardResume).toHaveBeenCalledWith("p1", "shell-p1");
    expect(onResume).toHaveBeenCalledWith({
      conversationId: "shell-p1",
      prompt: "Resume the work card",
    });
  });

  it("a card on a cabin chat resumes in a new chat of this app's", async () => {
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    api.workboardResume.mockResolvedValue({
      conversationId: "shell-new",
      prompt: "Resume the work card",
      background: false,
      page: board({ blocked: [PAUSED] }),
    });
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Resume" }));
    const [, chat] = api.workboardResume.mock.calls[0];
    expect(PAUSED.chat).toBe("chat-p1");
    expect(chat).toMatch(/^shell-/);
  });

  it("Resume on a card that is gone says so and takes it off the page", async () => {
    api.getWorkboard
      .mockResolvedValueOnce(board({ blocked: [PAUSED] }))
      .mockResolvedValue(board({}));
    api.workboardResume.mockRejectedValue("That card is gone. The page now shows what is left.");
    const onResume = vi.fn();
    render(<Workboard onWork={() => {}} onResume={onResume} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(
      await screen.findByText("That card is gone. The page now shows what is left."),
    ).toBeVisible();
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Port the lexer/ })).toBeNull(),
    );
    expect(onResume).not.toHaveBeenCalled();
  });

  it("a run that resumes in the background opens no chat and says so", async () => {
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    api.workboardResume.mockResolvedValue({
      conversationId: "",
      prompt: "",
      background: true,
      page: board({ doing: [{ ...PAUSED, canResume: false }] }),
    });
    const onResume = vi.fn();
    render(<Workboard onWork={() => {}} onResume={onResume} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(
      await screen.findByText("Resumed in the background from where it left off."),
    ).toBeVisible();
    expect(onResume).not.toHaveBeenCalled();
  });

  it("Hand back, Move up and Move down go through act", async () => {
    const mine = { ...PAUSED, owner: "You" as const, canResume: false };
    const other = card({ id: "w-9", title: "Other" });
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    api.workboardAct
      .mockResolvedValueOnce(board({ todo: [other, mine] }))
      .mockResolvedValueOnce(board({ todo: [mine, other] }))
      .mockResolvedValueOnce(board({ todo: [other, mine] }));
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );

    await userEvent.click(screen.getByRole("button", { name: "Hand back" }));
    expect(api.workboardAct).toHaveBeenLastCalledWith("p1", {
      kind: "handBack",
    });
    expect(inCard("Port the lexer").getByText("You")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Resume" })).toBeNull();
    expect(
      inCard("Port the lexer").getByRole("button", { name: "Move down" }),
    ).toBeDisabled();

    await userEvent.click(
      inCard("Port the lexer").getByRole("button", { name: "Move up" }),
    );
    expect(api.workboardAct).toHaveBeenLastCalledWith("p1", {
      kind: "rank",
      up: true,
    });
    expect(
      inCard("Port the lexer").getByRole("button", { name: "Move up" }),
    ).toBeDisabled();

    await userEvent.click(
      inCard("Port the lexer").getByRole("button", { name: "Move down" }),
    );
    expect(api.workboardAct).toHaveBeenLastCalledWith("p1", {
      kind: "rank",
      up: false,
    });
  });

  it("leaves Resume out in the web app, and keeps Hand back and the log", async () => {
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    render(
      <Workboard onWork={() => {}} onResume={() => {}} resumable={false} />,
    );
    await userEvent.click(
      await screen.findByRole("button", { name: /Port the lexer/ }),
    );
    expect(screen.queryByRole("button", { name: "Resume" })).toBeNull();
    expect(screen.getByRole("button", { name: "Hand back" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Log" })).toBeVisible();
  });

  it("opens the card the Activity dock asks for", async () => {
    api.getWorkboard.mockResolvedValue(board({ blocked: [PAUSED] }));
    const onCards = vi.fn();
    render(
      <Workboard
        onWork={() => {}}
        onCards={onCards}
        openCard={{ id: "p1", n: 1 }}
      />,
    );
    await screen.findByRole("listitem", { name: "Port the lexer" });
    expect(
      inCard("Port the lexer").getByRole("list", { name: "Steps" }),
    ).toBeVisible();
    // onCards fires from an effect after the board renders.
    await waitFor(() =>
      expect(onCards).toHaveBeenCalledWith({ "chat-p1": "p1" }),
    );
  });

  it("reloads when the cabin saves the board", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    api.getWorkboard
      .mockResolvedValueOnce(board({ todo: [card()] }))
      .mockResolvedValueOnce(board({ doing: [card()] }, [], 2));
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("region", { name: "Todo" });
    expect(
      within(column("Todo")).getByText("Write release notes"),
    ).toBeVisible();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STAMP_EVERY_MS);
    });
    expect(api.getWorkboard).toHaveBeenCalledTimes(1);
    api.workboardStamp.mockResolvedValue(2);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STAMP_EVERY_MS);
    });
    await waitFor(() =>
      expect(
        within(column("Doing")).getByText("Write release notes"),
      ).toBeVisible(),
    );
    expect(api.getWorkboard).toHaveBeenCalledTimes(2);
  });
  it("Agent: do this queues a card, and the board shows it waiting for the cabin", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    const queued = board({ todo: [card({ queued: "Queued" })] });
    api.workboardAct.mockResolvedValue({
      ...queued,
      queueNote: "Queued cards start once nothing else is running.",
    });
    // The desktop window, as App renders it there: Resume and Queue are on.
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    const handOver = within(
      screen.getByRole("group", { name: "Agent: do this" }),
    );
    await userEvent.click(handOver.getByRole("button", { name: "Queue" }));
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", { kind: "queue" });
    expect(
      await screen.findByText("Queued cards start once nothing else is running."),
    ).toBeVisible();
    expect(
      inCard("Write release notes").getAllByText("Queued")[0],
    ).toBeVisible();
    await userEvent.click(
      screen.getByRole("button", { name: "Take off the queue" }),
    );
    expect(api.workboardAct).toHaveBeenLastCalledWith("w-1", {
      kind: "unqueue",
    });
  });

  it("the web app offers Now but not Queue, which the desktop refuses from a browser", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    render(<Workboard onWork={() => {}} onResume={() => {}} resumable={false} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    const handOver = within(
      screen.getByRole("group", { name: "Agent: do this" }),
    );
    expect(handOver.getByRole("button", { name: "Now" })).toBeVisible();
    expect(handOver.queryByRole("button", { name: "Queue" })).toBeNull();
  });

  it("Now is Work: the card's prompt goes to the chat box", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.workboardWork.mockResolvedValue({
      prompt: "Work on this workboard card",
      page: MOVED,
    });
    const onWork = vi.fn();
    render(<Workboard onWork={onWork} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Now" }));
    expect(api.workboardWork).toHaveBeenCalledWith("w-1");
    expect(onWork).toHaveBeenCalledWith("Work on this workboard card");
  });

  it("blocks with a reason, sets the priority and saves your steps", async () => {
    const steps = card({
      steps: [{ text: "Read the spec", status: "done" }],
      stepsText: "[x] Read the spec",
    });
    api.getWorkboard.mockResolvedValue(board({ todo: [steps] }));
    api.workboardAct.mockResolvedValue(board({ todo: [steps] }));
    render(<Workboard onWork={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );

    await userEvent.click(screen.getByRole("button", { name: "Block…" }));
    const block = within(screen.getByRole("form", { name: "Block" }));
    expect(block.getByRole("button", { name: "Block" })).toBeDisabled();
    await userEvent.type(
      block.getByRole("textbox", { name: "What is it waiting on?" }),
      "Waiting on review",
    );
    await userEvent.click(block.getByRole("button", { name: "Block" }));
    expect(api.workboardAct).toHaveBeenLastCalledWith("w-1", {
      kind: "block",
      reason: "Waiting on review",
    });

    await userEvent.selectOptions(
      screen.getByRole("combobox", { name: "Priority" }),
      "high",
    );
    expect(api.workboardAct).toHaveBeenLastCalledWith("w-1", {
      kind: "priority",
      priority: "high",
    });

    await userEvent.click(screen.getByRole("button", { name: "Edit steps" }));
    const box = screen.getByRole("textbox", { name: "Steps" });
    expect(box).toHaveValue("[x] Read the spec");
    await userEvent.type(box, "{enter}Write the parser");
    await userEvent.click(screen.getByRole("button", { name: "Save steps" }));
    expect(api.workboardAct).toHaveBeenLastCalledWith("w-1", {
      kind: "steps",
      text: "[x] Read the spec\nWrite the parser",
    });
  });

  it("Unblock shows on a blocked card", async () => {
    const blocked = card({
      checkpoint: { goal: "", next: "", blocker: "Review", refs: [] },
    });
    api.getWorkboard.mockResolvedValue(board({ blocked: [blocked] }));
    api.workboardAct.mockResolvedValue(board({ todo: [card()] }));
    render(<Workboard onWork={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    expect(screen.queryByRole("group", { name: "Agent: do this" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Unblock" }));
    expect(api.workboardAct).toHaveBeenCalledWith("w-1", { kind: "unblock" });
  });

  it("a drop on a card in the same lane puts the dragged card above it", async () => {
    const other = card({ id: "w-3", title: "Ship it" });
    const start = board({ todo: [card(), other] });
    api.getWorkboard.mockResolvedValue(start);
    api.workboardAct.mockImplementation(async (id, what) => applyAct(start, id, what));
    layoutBoard();
    render(<Workboard onWork={() => {}} />);
    const ship = await screen.findByRole("listitem", { name: "Ship it" });
    await mouseDrag(ship, () =>
      centerOf(screen.getByRole("listitem", { name: "Write release notes" })),
    );
    expect(api.workboardAct).toHaveBeenCalledTimes(1);
    expect(api.workboardAct).toHaveBeenCalledWith("w-3", {
      kind: "place",
      to: "todo",
      before: "w-1",
    });
    await waitFor(() => expect(laneTitles("Todo")).toEqual(["Ship it", "Write release notes"]));
  });

  it("starts a playbook on the card and makes it recurring", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    api.getPlaybooks.mockResolvedValue({
      rows: [
        {
          id: "linux_repair",
          name: "Linux repair",
          summary: "",
          source: "shipped",
          fits: "",
          steps: "",
          text: "",
        },
      ],
      problems: [],
    });
    api.workboardPlaybook.mockResolvedValue({
      prompt: "Work on this workboard card",
      page: TODO,
    });
    api.workboardRecur.mockResolvedValue(TODO);
    const onWork = vi.fn();
    render(<Workboard onWork={onWork} onResume={() => {}} />);
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Start a flow" }));
    const start = within(screen.getByRole("group", { name: "Start a flow" }));
    expect(start.getByRole("button", { name: "Start" })).toBeDisabled();
    await userEvent.selectOptions(
      await start.findByRole("combobox", { name: "Playbook" }),
      "linux_repair",
    );
    await userEvent.click(start.getByRole("button", { name: "Start" }));
    expect(api.workboardPlaybook).toHaveBeenCalledWith(
      "w-1",
      "linux_repair",
      "Linux repair",
    );
    expect(onWork).toHaveBeenCalledWith("Work on this workboard card");

    const recur = within(
      screen.getByRole("group", { name: "Make it recurring" }),
    );
    await userEvent.selectOptions(
      recur.getByRole("combobox", { name: "Schedule" }),
      "1",
    );
    await userEvent.click(
      recur.getByRole("button", { name: "Make it recurring" }),
    );
    expect(api.workboardRecur).toHaveBeenCalledWith("w-1", 1);
  });

  it("leaves Start a flow out of the web app", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    render(
      <Workboard onWork={() => {}} onResume={() => {}} resumable={false} />,
    );
    await userEvent.click(
      await screen.findByRole("button", { name: /Write release notes/ }),
    );
    expect(screen.queryByRole("group", { name: "Start a flow" })).toBeNull();
    expect(
      screen.getByRole("group", { name: "Make it recurring" }),
    ).toBeVisible();
  });

  it("shows 2/5 progress, 5 step checkboxes, toggles a step, and unlinks cleanly", async () => {
    const steps: BoardCard["steps"] = [
      { text: "One", status: "done", how: "read" },
      { text: "Two", status: "done", how: "edit" },
      { text: "Three", status: "doing", how: "build" },
      { text: "Four", status: "planned", how: "test" },
      { text: "Five", status: "planned", how: "ship" },
    ];
    const linked = board({
      todo: [card({ id: "w-linked", title: "Linked mission", chat: "shell-chat-5", progress: [2, 5], steps })],
    });
    const unlinked = board({
      todo: [card({ id: "w-linked", title: "Linked mission", chat: null, progress: [2, 5], steps })],
    });
    const relinked = board({
      todo: [card({ id: "w-linked", title: "Linked mission", chat: "shell-chat-5", progress: [2, 5], steps })],
    });
    api.getWorkboard.mockResolvedValue(linked);
    api.workboardAct.mockImplementation(async (_id, what) => {
      if (what.kind === "unlink") return unlinked;
      if (what.kind === "relink") return relinked;
      return linked;
    });
    render(<Workboard onWork={() => {}} onResume={() => {}} />);

    expect(await screen.findByText("2/5")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: /Linked mission/ }));
    expect(screen.getAllByText("2/5").length).toBeGreaterThanOrEqual(2);
    for (const label of ["One", "Two", "Three", "Four", "Five"]) {
      expect(screen.getByRole("checkbox", { name: label })).toBeInTheDocument();
    }
    await userEvent.click(screen.getByRole("checkbox", { name: "Three" }));
    expect(api.workboardAct).toHaveBeenCalledWith("w-linked", {
      kind: "toggleStep",
      index: 2,
      done: true,
    });
    const more = await openMore("Linked mission");
    await userEvent.click(more.getByRole("menuitem", { name: "Unlink" }));
    expect(api.workboardAct).toHaveBeenCalledWith("w-linked", { kind: "unlink" });
    expect(inCard("Linked mission").queryByRole("group", { name: "Unlink Linked mission?" })).toBeNull();
    const undo = await screen.findByRole("button", { name: "Undo" });
    expect(screen.getByText("Unlinked Linked mission.")).toBeVisible();

    await userEvent.click(undo);
    expect(api.workboardAct).toHaveBeenCalledWith("w-linked", {
      kind: "relink",
      chat: "shell-chat-5",
    });
    expect(await screen.findByText("Restored chat link on Linked mission.")).toBeVisible();
  });

  it("offers Try again when initial workboard load fails and recovers on retry", async () => {
    api.getWorkboard
      .mockRejectedValueOnce("workboard.json is locked")
      .mockResolvedValueOnce(board({ todo: [card({ id: "w-ok", title: "Recovered card" })] }));
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    expect(await screen.findByRole("status")).toHaveTextContent("workboard.json is locked");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Recovered card")).toBeInTheDocument();
  });

  it("closes an open card detail panel on Escape", async () => {
    api.getWorkboard.mockResolvedValue(board({ todo: [card({ id: "w-esc", title: "Close me" })] }));
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /Close me/ }));
    expect(screen.getByRole("button", { name: "Log" })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("button", { name: "Log" })).toBeNull();
  });

  it("focuses Card title from empty-state New card CTA", async () => {
    api.getWorkboard.mockResolvedValue(board({}));
    render(<Workboard onWork={() => {}} />);
    expect(await screen.findByRole("heading", { name: "Board is clear" })).toBeVisible();
    const cta = await screen.findByRole("button", { name: "New card" });
    await userEvent.click(cta);
    expect(screen.getByLabelText("Card title")).toHaveFocus();
  });

  it("renders a fresh New badge inside metadata rather than squeezing the title row", async () => {
    api.getWorkboard.mockResolvedValue(
      board({
        followUp: [card({ id: "fu-fresh", title: "Nightly summary", fresh: true, owner: "Agent" })],
      }),
    );
    render(<Workboard onWork={() => {}} />);
    const item = await screen.findByRole("listitem", { name: "Nightly summary" });
    const badge = within(item).getByText("New");
    expect(badge).toHaveClass("work-badge", "fresh");
    expect(item.querySelector(".work-head")?.textContent).not.toContain("New");
  });

  it("hides redundant ring/TodoProgress on workflow and step-free cards, shows Running badge, and quiets blocked Work", async () => {
    const plain = card({ id: "p-0", title: "Plain running", owner: "Agent", running: true, steps: [] });
    const wfBlocked = card({
      id: "wf-b",
      title: "Blocked workflow",
      owner: "Agent",
      progress: [1, 2],
      workflow: { name: "Deploy", retryMax: 3 },
      steps: [
        { text: "Build", status: "done", check: { kind: "command", needsYou: false, attempts: 1, verdict: "pass" } },
        { text: "Verify", status: "failed", check: { kind: "human", needsYou: true, attempts: 3, verdict: "fail" } },
      ],
      checkpoint: { goal: "", next: "", blocker: "Check timed out", refs: [] },
    });
    api.getWorkboard.mockResolvedValue(board({ doing: [plain], blocked: [wfBlocked] }));
    render(<Workboard onWork={() => {}} />);

    const plainCard = await screen.findByRole("listitem", { name: "Plain running" });
    expect(within(plainCard).getByText("Running")).toBeVisible();
    expect(plainCard.querySelector(".work-ring")).toBeNull();

    const wfCard = screen.getByRole("listitem", { name: "Blocked workflow" });
    expect(wfCard.querySelector(".work-ring")).toBeNull();
    expect(wfCard.querySelector(".work-card-progress")).toBeNull();
    expect(within(wfCard).getByText("1/2")).toBeVisible();
    expect(within(wfCard).getByText("Needs you")).toBeVisible();
    expect(within(wfCard).getByRole("button", { name: "Work" })).toHaveClass("quiet");
    expect(within(wfCard).getByRole("button", { name: "Retry" })).toHaveClass("wb-card-primary");
  });

  it("does not start a pointer drag from selectable notes or report text", async () => {
    const noted = card({ id: "w-n", title: "Noted card", notes: "Selectable note", result: "Exit 0" });
    api.getWorkboard.mockResolvedValue(board({ todo: [noted], doing: [card({ id: "w-2", title: "Other" })] }));
    layoutBoard();
    render(<Workboard onWork={() => {}} />);

    const noteEl = await screen.findByText("Notes: Selectable note");
    const box = centerOf(screen.getByRole("listitem", { name: "Noted card" }));
    fireEvent.mouseDown(noteEl, { button: 0, ...box });
    fireEvent.mouseMove(document, { clientX: box.clientX + 20, clientY: box.clientY + 20 });
    expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull();

    const preEl = screen.getByText("Exit 0");
    fireEvent.mouseDown(preEl, { button: 0, ...box });
    fireEvent.mouseMove(document, { clientX: box.clientX + 20, clientY: box.clientY + 20 });
    expect(screen.queryByRole("region", { name: "Follow up" })).toBeNull();
  });

  it("clamps More menu when it would overflow the right viewport edge", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.classList.contains("board-menu")) {
        return {
          left: window.innerWidth - 40,
          right: window.innerWidth + 100,
          top: 100,
          bottom: 220,
          width: 140,
          height: 120,
          x: window.innerWidth - 40,
          y: 100,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return { left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    });
    render(<Workboard onWork={() => {}} />);
    const more = (await screen.findAllByRole("button", { name: "More" }))[0];
    await userEvent.click(more);
    expect(screen.getByRole("menu", { name: "More actions" })).toHaveAttribute("data-align", "end");
    spy.mockRestore();
  });

  it("keeps card chat draft on Escape in chat or IME composing Escape, and preserves draft across collapse/reopen", async () => {
    api.getWorkboard.mockResolvedValue(TODO);
    render(<Workboard onWork={() => {}} onResume={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /Write release notes/ }));

    const chatBox = screen.getByLabelText("Message the card's agent");
    await userEvent.type(chatBox, "keep this draft");
    await userEvent.keyboard("{Escape}");
    expect(screen.getByLabelText("Message the card's agent")).toHaveValue("keep this draft");
    expect(screen.getByRole("button", { name: "Log" })).toBeVisible();

    const logBtn = screen.getByRole("button", { name: "Log" });
    logBtn.focus();
    fireEvent.keyDown(logBtn, { key: "Escape", isComposing: true });
    expect(screen.getByRole("button", { name: "Log" })).toBeVisible();

    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("button", { name: "Log" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: /Write release notes/ }));
    expect(screen.getByLabelText("Message the card's agent")).toHaveValue("keep this draft");
  });

  it("asks before Stop run and shows card-scoped errors on that card", async () => {
    const runningCard = card({
      id: "w-run",
      title: "Build installer",
      running: true,
      steps: [{ text: "Compile", status: "doing" }],
    });
    api.getWorkboard.mockResolvedValue(board({ doing: [runningCard] }));
    api.workboardAct
      .mockRejectedValueOnce("Still busy in another window")
      .mockResolvedValueOnce(board({ doing: [{ ...runningCard, running: false, steps: [] }] }));
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Build installer" });

    const more = await openMore("Build installer");
    expect(more.queryByRole("menuitem", { name: "Cancel" })).toBeNull();
    await userEvent.click(more.getByRole("menuitem", { name: "Stop run" }));
    expect(api.workboardAct).not.toHaveBeenCalled();

    const ask = inCard("Build installer").getByRole("group", { name: "Stop running Build installer?" });
    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(api.workboardAct).not.toHaveBeenCalled();

    const moreRetry = await openMore("Build installer");
    await userEvent.click(moreRetry.getByRole("menuitem", { name: "Stop run" }));
    await userEvent.click(
      within(inCard("Build installer").getByRole("group", { name: "Stop running Build installer?" })).getByRole(
        "button",
        { name: "Stop run" },
      ),
    );
    expect(api.workboardAct).toHaveBeenCalledWith("w-run", { kind: "cancel" });
    expect(await inCard("Build installer").findByRole("status")).toHaveTextContent("Still busy in another window");
  });

  it("filters active lanes by title, detail or notes, disables drag while filtered, and keeps Archived independent", async () => {
    const seeded = board(
      {
        followUp: [card({ id: "f-1", title: "Confirm deploy", detail: "Check staging", fresh: true })],
        todo: [card({ id: "t-1", title: "Write changelog", notes: "Mention alpha release" })],
        doing: [card({ id: "d-1", title: "Fix parser", detail: "Handle ALPHA tokens" })],
        blocked: [card({ id: "b-1", title: "Await review", notes: "alpha owner away" })],
        done: [card({ id: "x-1", title: "Alpha smoke test" })],
      },
      [card({ id: "a-1", title: "Old alpha task", archivedMs: 1000 })],
    );
    api.getWorkboard.mockResolvedValue(seeded);
    render(<Workboard onWork={() => {}} />);
    await screen.findByRole("listitem", { name: "Write changelog" });

    const filterInput = screen.getByRole("textbox", { name: "Find an active card" });
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
    expect(inCard("Write changelog").getByRole("button", { name: "Drag card" })).toBeInTheDocument();

    // Open Archived and type an independent archived query.
    await userEvent.click(screen.getByRole("button", { name: "Archived (1)" }));
    const archivedInput = screen.getByRole("textbox", { name: "Find an archived card" });
    await userEvent.type(archivedInput, "old alpha");
    expect(screen.getByRole("listitem", { name: "Old alpha task" })).toBeInTheDocument();

    // Filter active lanes case-insensitively across title/detail/notes.
    await userEvent.type(filterInput, "  ALPHA  ");
    expect(screen.getByRole("button", { name: "Clear" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "Confirm deploy" })).toBeNull();
    expect(laneTitles("Todo")).toEqual(["Write changelog"]);
    expect(laneTitles("Doing")).toEqual(["Fix parser"]);
    expect(laneTitles("Needs Attention")).toEqual(["Await review"]);
    expect(laneTitles("Done")).toEqual(["Alpha smoke test"]);
    // Visible count updates in lane header.
    expect(within(column("Todo")).getByText("1")).toBeInTheDocument();
    // Dragging is disabled while filtered.
    expect(inCard("Write changelog").queryByRole("button", { name: "Drag card" })).toBeNull();
    // Archived search remains independent.
    expect(archivedInput).toHaveValue("old alpha");
    expect(screen.getByRole("listitem", { name: "Old alpha task" })).toBeInTheDocument();

    // Clear button restores all cards and re-enables drag.
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(filterInput).toHaveValue("");
    expect(screen.getByRole("listitem", { name: "Confirm deploy" })).toBeInTheDocument();
    expect(inCard("Write changelog").getByRole("button", { name: "Drag card" })).toBeInTheDocument();
    expect(archivedInput).toHaveValue("old alpha");

    // Escape clears the active filter.
    await userEvent.type(filterInput, "deploy");
    expect(laneTitles("Follow up")).toEqual(["Confirm deploy"]);
    expect(screen.queryByRole("listitem", { name: "Write changelog" })).toBeNull();
    fireEvent.keyDown(filterInput, { key: "Escape" });
    expect(filterInput).toHaveValue("");
    expect(screen.getByRole("listitem", { name: "Write changelog" })).toBeInTheDocument();

    // Filtered-empty state shows "No active card matches." + "Clear filter".
    await userEvent.type(filterInput, "zzznomatch");
    expect(screen.getByText("No active card matches.")).toBeInTheDocument();
    expect(screen.queryByText("Board is clear")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(filterInput).toHaveValue("");
    expect(screen.getByRole("listitem", { name: "Write changelog" })).toBeInTheDocument();

    // Adding a card while filtered keeps the filter.
    api.workboardAdd.mockResolvedValueOnce(
      board({
        ...Object.fromEntries(seeded.columns.map((c) => [c.lane, c.cards])),
        todo: [card({ id: "t-1", title: "Write changelog", notes: "Mention alpha release" }), card({ id: "t-2", title: "Fresh card" })],
      }, seeded.archived),
    );
    await userEvent.type(filterInput, "alpha");
    await userEvent.type(screen.getByRole("textbox", { name: "Card title" }), "Fresh card");
    await userEvent.click(screen.getByRole("button", { name: "Add card" }));
    await waitFor(() => expect(api.workboardAdd).toHaveBeenCalledWith("Fresh card", ""));
    expect(filterInput).toHaveValue("alpha");

    // Switching to Sessions tab resets the active filter.
    await userEvent.click(screen.getByRole("tab", { name: "Sessions" }));
    await userEvent.click(screen.getByRole("tab", { name: "Cards" }));
    expect(screen.getByRole("textbox", { name: "Find an active card" })).toHaveValue("");
  });

  it("still shows Board is clear when the board truly has no active cards", async () => {
    api.getWorkboard.mockResolvedValue(board({}));
    render(<Workboard onWork={() => {}} />);
    expect(await screen.findByText("Board is clear")).toBeInTheDocument();
    expect(screen.queryByText("No active card matches.")).toBeNull();
    expect(screen.getByText(BOARD_EMPTY)).toBeInTheDocument();
  });
});
