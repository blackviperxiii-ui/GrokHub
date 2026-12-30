import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { JournalAct, JournalMission, JournalPage, JournalQuestion } from "./api";

const api = vi.hoisted(() => ({
  getJournal: vi.fn<() => Promise<JournalPage>>(),
  journalAdd: vi.fn<(question: string) => Promise<JournalPage>>(),
  journalAct: vi.fn<(id: string, act: JournalAct) => Promise<JournalPage>>(),
  journalToBoard: vi.fn<(id: string) => Promise<JournalPage>>(),
  journalToMission: vi.fn<(id: string, conversationId: string) => Promise<JournalMission>>(),
}));

vi.mock("./api", () => api);
vi.mock("./Chat", () => ({ newConversationId: () => "shell-new" }));

import stylesCss from "./styles.css?raw";
import { editorCloseHandlers, editorDirtyPath, isEditorDirty, resetEditorDirtyForTests } from "./features/unsaved/editorDirty";
import { Journal, JOURNAL_EMPTY } from "./Journal";

function question(over: Partial<JournalQuestion> = {}): JournalQuestion {
  return {
    id: "q1",
    question: "Ship the shell first?",
    status: "Open",
    active: true,
    options: [
      { id: "o1", label: "Yes" },
      { id: "o2", label: "Wait" },
    ],
    leaning: null,
    chosen: null,
    mission: null,
    boardId: null,
    ...over,
  };
}

const EMPTY: JournalPage = { active: [], history: [] };

function card(name: string) {
  return within(screen.getByRole("listitem", { name }));
}

describe("Journal", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("says what to do when there are no questions, and adds one", async () => {
    api.getJournal.mockResolvedValue(EMPTY);
    api.journalAdd.mockResolvedValue({ active: [question()], history: [] });
    render(<Journal onMission={() => {}} />);
    expect(await screen.findByText(JOURNAL_EMPTY)).toBeVisible();

    const box = screen.getByLabelText("A decision you're weighing");
    await userEvent.type(box, "Ship the shell first?{Enter}");
    expect(api.journalAdd).toHaveBeenCalledWith("Ship the shell first?");
    expect(card("Ship the shell first?").getByText("Open")).toBeVisible();
    expect(box).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent("Added.");
  });

  describe("unsaved words", () => {
    beforeEach(() => resetEditorDirtyForTests());

    async function typeBoth() {
      api.getJournal.mockResolvedValue({ active: [question()], history: [] });
      render(<Journal onMission={() => {}} />);
      await userEvent.type(await screen.findByLabelText("New option"), "  ");
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(screen.getByLabelText("New option"), "Later");
      expect(editorDirtyPath()).toBe("Journal option");
      await userEvent.type(screen.getByLabelText("A decision you're weighing"), "Hire?");
      expect(editorDirtyPath()).toBe("Journal question, Journal option");
    }

    it("are saved by the close prompt; one that fails stays, and a retry adds nothing twice", async () => {
      await typeBoth();
      const page = { active: [question()], history: [] };
      api.journalAdd.mockResolvedValue(page);
      api.journalAct.mockRejectedValueOnce(new Error("disk full")).mockResolvedValue(page);
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("disk full"));
      expect(editorDirtyPath()).toBe("Journal option");
      await act(() => editorCloseHandlers()!.save());
      expect(api.journalAdd.mock.calls).toEqual([["Hire?"]]);
      expect(api.journalAct).toHaveBeenLastCalledWith("q1", { kind: "addOption", label: "Later" });
      expect(isEditorDirty()).toBe(false);
      expect(screen.getByLabelText("New option")).toHaveValue("");
    });

    it("a retry adds nothing twice when the page is hidden behind another tab", async () => {
      const page = { active: [question()], history: [] };
      api.getJournal.mockResolvedValue(page);
      const view = (mode: "visible" | "hidden") => (
        <Activity mode={mode}>
          <Journal onMission={() => {}} />
        </Activity>
      );
      const { rerender } = render(view("visible"));
      await userEvent.type(await screen.findByLabelText("New option"), "Later");
      await userEvent.type(screen.getByLabelText("A decision you're weighing"), "Hire?");
      rerender(view("hidden"));
      api.journalAdd.mockResolvedValue(page);
      api.journalAct.mockRejectedValueOnce(new Error("disk full")).mockResolvedValue(page);
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("disk full"));
      await act(() => editorCloseHandlers()!.save());
      expect(api.journalAdd).toHaveBeenCalledTimes(1);
      expect(isEditorDirty()).toBe(false);
      rerender(view("visible"));
      expect(isEditorDirty()).toBe(false);
    });

    it("are dropped by Discard", async () => {
      await typeBoth();
      act(() => editorCloseHandlers()!.discard());
      expect(isEditorDirty()).toBe(false);
      expect(screen.getByLabelText("New option")).toHaveValue("");
      expect(screen.getByLabelText("A decision you're weighing")).toHaveValue("");
      expect(api.journalAdd).not.toHaveBeenCalled();
    });
  });

  it("leans, then decides on the leaning", async () => {
    api.getJournal.mockResolvedValue({ active: [question()], history: [] });
    api.journalAct
      .mockResolvedValueOnce({
        active: [question({ leaning: "o2" })],
        history: [],
      })
      .mockResolvedValueOnce({
        active: [],
        history: [question({ status: "Decided", active: false, chosen: "Wait" })],
      });
    render(<Journal onMission={() => {}} />);
    expect(await screen.findByRole("button", { name: "Decide" })).toBeDisabled();

    await userEvent.click(screen.getByRole("button", { name: "Wait" }));
    expect(api.journalAct).toHaveBeenCalledWith("q1", {
      kind: "lean",
      optionId: "o2",
    });
    expect(screen.getByRole("button", { name: "Wait" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Open · leaning Wait")).toBeVisible();

    expect(screen.getByRole("group", { name: "Options for Ship the shell first?" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Decide on Wait" }));
    expect(api.journalAct).toHaveBeenLastCalledWith("q1", {
      kind: "decide",
      optionId: "o2",
    });
    expect(screen.getByRole("status")).toHaveTextContent("Decided: Wait.");
    expect(screen.getByText(JOURNAL_EMPTY)).toBeVisible();
    expect(screen.getByText("History (1)")).toBeVisible();
    expect(screen.getByText("Decided · Wait", { selector: ".card-status" })).toBeInTheDocument();
  });

  it("adds an option and hides the box at five", async () => {
    const four = question({
      options: ["a", "b", "c", "d"].map((label) => ({ id: label, label })),
    });
    api.getJournal.mockResolvedValue({ active: [four], history: [] });
    api.journalAct.mockResolvedValue({
      active: [question({ options: [...four.options, { id: "e", label: "e" }] })],
      history: [],
    });
    render(<Journal onMission={() => {}} />);
    await userEvent.type(await screen.findByLabelText("New option"), "e{Enter}");
    expect(api.journalAct).toHaveBeenCalledWith("q1", {
      kind: "addOption",
      label: "e",
    });
    expect(screen.getByRole("button", { name: "e" })).toBeVisible();
    expect(screen.queryByLabelText("New option")).toBeNull();
  });

  it("To mission opens a new chat the first time and its own chat after", async () => {
    const mission: JournalMission = {
      conversationId: "shell-new",
      title: "Ship the shell first?",
      prompt: "Mission from my decision journal: Ship the shell first?",
    };
    const onMission = vi.fn();
    api.getJournal.mockResolvedValueOnce({ active: [question()], history: [] }).mockResolvedValue({
      active: [question({ status: "Investigating", mission: "shell-new" })],
      history: [],
    });
    api.journalToMission.mockResolvedValue(mission);
    render(<Journal onMission={onMission} />);

    await userEvent.click(await screen.findByRole("button", { name: "To mission" }));
    expect(api.journalToMission).toHaveBeenCalledWith("q1", "shell-new");
    expect(onMission).toHaveBeenCalledWith(mission);
    expect(await screen.findByText("Investigating")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Back to mission" }));
    expect(api.journalToMission).toHaveBeenLastCalledWith("q1", "shell-new");
  });

  it("a deferred question only reopens or abandons", async () => {
    api.getJournal.mockResolvedValue({
      active: [question({ status: "Deferred" })],
      history: [],
    });
    api.journalAct.mockResolvedValue({ active: [question()], history: [] });
    render(<Journal onMission={() => {}} />);
    const buttons = within(await screen.findByRole("listitem", { name: "Ship the shell first?" }))
      .getAllByRole("button")
      .map((b) => b.textContent);
    expect(buttons).toEqual(["Yes", "Wait", "Reopen", "Abandon"]);
    await userEvent.click(screen.getByRole("button", { name: "Reopen" }));
    expect(api.journalAct).toHaveBeenCalledWith("q1", { kind: "reopen" });
    expect(screen.getByRole("button", { name: "To mission" })).toBeVisible();
  });

  it("shows the error and reloads when the cabin removed the question", async () => {
    api.getJournal
      .mockResolvedValueOnce({ active: [question()], history: [] })
      .mockResolvedValue(EMPTY);
    api.journalAct.mockRejectedValue("That question is gone. The page now shows what is left.");
    render(<Journal onMission={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Defer" }));
    expect(screen.getByRole("status")).toHaveTextContent(
      "That question is gone. The page now shows what is left.",
    );
    expect(await screen.findByText(JOURNAL_EMPTY)).toBeVisible();
  });

  it("offers Try again when the journal will not load, and shows it once it does", async () => {
    api.getJournal
      .mockRejectedValueOnce("decisions.json: expected value at line 1 column 1")
      .mockResolvedValue({ active: [question()], history: [] });
    render(<Journal onMission={() => {}} />);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "decisions.json: expected value at line 1 column 1",
    );
    expect(screen.queryByText(JOURNAL_EMPTY)).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(
      await screen.findByText("Ship the shell first?", {
        selector: ".card-title",
      }),
    ).toBeVisible();
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(api.getJournal).toHaveBeenCalledTimes(2);
  });

  it("brings an abandoned question back from History, but not a decided one", async () => {
    api.getJournal.mockResolvedValue({
      active: [],
      history: [
        question({
          id: "q2",
          question: "Keep Imagine?",
          status: "Abandoned",
          active: false,
        }),
        question({ status: "Decided", active: false, chosen: "Wait" }),
      ],
    });
    api.journalAct.mockResolvedValue({
      active: [question({ id: "q2", question: "Keep Imagine?" })],
      history: [question({ status: "Decided", active: false, chosen: "Wait" })],
    });
    render(<Journal onMission={() => {}} />);
    await screen.findByText("History (2)");
    await userEvent.click(screen.getByText("History (2)"));
    const decided = within(screen.getByRole("listitem", { name: "Ship the shell first?" }));
    expect(decided.getAllByRole("button").map((b) => b.textContent)).toEqual(["To Workboard"]);

    await userEvent.click(
      within(screen.getByRole("listitem", { name: "Keep Imagine?" })).getByRole("button", {
        name: "Reopen",
      }),
    );
    expect(api.journalAct).toHaveBeenCalledWith("q2", { kind: "reopen" });
    expect(screen.getByRole("status")).toHaveTextContent("Reopened.");
    expect(screen.getByText("History (1)")).toBeVisible();
    expect(card("Keep Imagine?").getByText("Open")).toBeVisible();
  });

  it("removes an option, and hides the × at one option or when deferred", async () => {
    api.getJournal.mockResolvedValue({ active: [question({ leaning: "o2" })], history: [] });
    api.journalAct.mockResolvedValue({
      active: [question({ options: [{ id: "o1", label: "Yes" }] })],
      history: [],
    });
    render(<Journal onMission={() => {}} />);
    expect(await screen.findByText("Open · leaning Wait")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Remove option Wait" }));
    expect(api.journalAct).toHaveBeenCalledWith("q1", { kind: "removeOption", optionId: "o2" });
    expect(screen.queryByRole("button", { name: "Wait" })).toBeNull();
    expect(screen.getByText("Open")).toBeVisible();
    expect(screen.queryByText(/leaning/)).toBeNull();
    expect(screen.queryByRole("button", { name: /Remove option/ })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Option removed.");
  });

  it("puts a question on the Workboard once, then shows On board", async () => {
    api.getJournal.mockResolvedValue({ active: [question()], history: [] });
    api.journalToBoard.mockResolvedValue({ active: [question({ boardId: "c1" })], history: [] });
    render(<Journal onMission={() => {}} />);

    await userEvent.click(await screen.findByRole("button", { name: "To Workboard" }));
    expect(api.journalToBoard).toHaveBeenCalledWith("q1");
    expect(screen.getByRole("button", { name: "On board" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "To Workboard" })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Added to the Workboard.");
    expect(api.journalToBoard).toHaveBeenCalledTimes(1);
  });

  it("opens a finished question's mission chat without drafting a message", async () => {
    const onMission = vi.fn();
    const onOpenChat = vi.fn();
    api.getJournal.mockResolvedValue({
      active: [],
      history: [
        question({ status: "Decided", active: false, mission: "chat-7" }),
        question({ id: "q2", question: "Keep Imagine?", status: "Abandoned", active: false }),
      ],
    });
    render(<Journal onMission={onMission} onOpenChat={onOpenChat} />);
    await userEvent.click(await screen.findByText("History (2)"));

    await userEvent.click(card("Ship the shell first?").getByRole("button", { name: "Open mission" }));
    expect(onOpenChat).toHaveBeenCalledWith("chat-7");
    expect(onMission).not.toHaveBeenCalled();
    expect(api.journalToMission).not.toHaveBeenCalled();
    expect(card("Keep Imagine?").queryByRole("button", { name: "Open mission" })).toBeNull();
    expect(card("Keep Imagine?").queryByRole("button", { name: "To Workboard" })).toBeNull();
  });

  it("lays open and finished questions out in card grids with their actions on the bottom edge", async () => {
    api.getJournal.mockResolvedValue({
      active: [question(), question({ id: "q2", question: "Move the review?", options: [] })],
      history: [question({ id: "q3", question: "Rename it?", status: "Abandoned", active: false })],
    });
    render(
      <>
        <style>{stylesCss}</style>
        <Journal onMission={() => {}} />
      </>,
    );
    const open = await screen.findByRole("listitem", { name: "Ship the shell first?" });
    await userEvent.click(screen.getByText("History (1)"));
    const done = screen.getByRole("listitem", { name: "Rename it?" });
    for (const item of [open, done]) {
      expect(getComputedStyle(item.parentElement!).display).toBe("grid");
      expect(getComputedStyle(item.parentElement!).getPropertyValue("--grid-min")).toBe("360px");
      expect(getComputedStyle(item.lastElementChild!).marginTop).toBe("auto");
    }
    expect(open.parentElement!.children).toHaveLength(2);
    // Remove sits beside its option, not under it.
    const option = within(open).getByRole("button", { name: "Remove option Yes" }).parentElement!;
    expect(getComputedStyle(option).flexDirection).toBe("row");
  });
});
