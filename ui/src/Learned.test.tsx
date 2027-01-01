import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LearnedAct, LearnedRow, LearnedTrust, LearnedView, MemoryNotes, TrustRow } from "./api";

const api = vi.hoisted(() => ({
  getLearned: vi.fn<() => Promise<LearnedView>>(),
  learnedAct: vi.fn<(act: LearnedAct) => Promise<LearnedView>>(),
  learnedSay: vi.fn<(line: string) => Promise<string>>(),
  forgetLearnedPatterns: vi.fn<() => Promise<LearnedView>>(),
  getMemory: vi.fn<() => Promise<MemoryNotes>>(),
  editMemoryRow: vi.fn<(id: string, text: string) => Promise<MemoryNotes>>(),
  pauseMemoryRow: vi.fn<(id: string, paused: boolean) => Promise<MemoryNotes>>(),
  forgetMemoryRow: vi.fn<(id: string) => Promise<MemoryNotes>>(),
  undoForgetMemoryRow: vi.fn<(id: string) => Promise<MemoryNotes>>(),
  // Learned mounts PlaybookMismatchReview under Details; empty unless a suite drives it.
  playbookMismatchSummary: vi.fn(() => Promise.resolve({ rows: [], total: 0, hasMore: false })),
}));

vi.mock("./api", () => api);
vi.mock("./features/growth/growthApi", () => ({ getGrowth: async () => [], actGrowth: vi.fn() }));

import { notifyPersonalChange } from "./features/memory/personalChanges";

import {
  ASK_NO,
  ASK_YES,
  ASKS_NOTE,
  CARRY_NOTE,
  DECISIONS_EMPTY,
  IMPORT_WARN,
  LEARNED_EMPTY,
  LEARNED_PAUSED,
  LOOPS_NOTE,
  Learned,
  TRUST_ASKING,
  TRUST_NOTE,
  TRUST_RESTING,
  scoreLine,
  waitingLine,
} from "./Learned";

function row(over: Partial<LearnedRow> = {}): LearnedRow {
  return {
    key: "card:suggestion",
    title: "Suggestion cards",
    says: "You take these about 8 times in 10.",
    evidence: 10,
    sure: 54,
    stage: "suggesting",
    lastMs: 1_800_000_000_000,
    ...over,
  };
}

function dial(area: TrustRow["area"], label: string, to: TrustRow["dial"], over: Partial<TrustRow> = {}): TrustRow {
  return { area, label, dial: to, went: null, before: null, trend: "too_early", resting: false, ...over };
}

function trust(over: Partial<LearnedTrust> = {}): LearnedTrust {
  return {
    dials: [
      dial("settings", "Settings", "act"),
      dial("router", "Model choice", "watch"),
    ],
    goals: [],
    now: { quiet: false, busy: false, halted: false, gaming: false, onBattery: false },
    askingFirst: false,
    leftToday: 5,
    asks: [],
    decisions: [],
    ...over,
  };
}

function line(name: string) {
  const list = within(screen.getByRole("list", { name: "Learned" }));
  return within(list.getByRole("listitem", { name }));
}

/** Learned page notes share role=status with PlaybookMismatchReview under Details. */
function statusNote(text: string) {
  const hit = screen.getAllByRole("status").find((el) => el.textContent === text);
  expect(hit, `status note "${text}"`).toBeTruthy();
  return hit!;
}

function memNotes(rows: MemoryNotes["rows"] = []): MemoryNotes {
  return {
    global: "",
    workspace: "",
    globalPath: "/cfg/memory/MEMORY.md",
    workspacePath: "/ws/MEMORY.md",
    amr: true,
    writesOn: true,
    rows,
    cleanup: null,
  };
}

function sampleLoop(): MemoryNotes["rows"][number] {
  return {
    id: "ctx-loop-1",
    text: "Verify builds with full test runs before replying",
    source: "reflected from chat",
    updated: "2026-12-02T00:00:00Z",
    proposed: false,
    paused: false,
    group: "How you like things done",
    corrects: "",
    category: "workflow",
    aliases: [],
    whySaved: "User rejects unverified edits",
    learned: "Run lint, build, and tests in one pass",
    continueLearning: "Check which command catches regressions fastest",
  };
}

describe("Learned", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getMemory.mockResolvedValue(memNotes());
    api.playbookMismatchSummary.mockResolvedValue({ rows: [], total: 0, hasMore: false });
  });

  it("says so when nothing is learned, while keeping unified Forget learned patterns available", async () => {
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    expect(await screen.findByText(LEARNED_EMPTY)).toBeVisible();
    expect(screen.getByRole("button", { name: "Forget learned patterns" })).toBeEnabled();
  });

  it("retries the initial learned list without reopening the page", async () => {
    api.getLearned.mockRejectedValueOnce(new Error("Couldn't load learned activity."))
      .mockResolvedValueOnce({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    expect(screen.getByText("Couldn't load learned activity.")).toBeVisible();
    await userEvent.click(retry);
    expect(await screen.findByRole("listitem", { name: "Suggestion cards" })).toBeVisible();
    expect(screen.queryByText("Couldn't load learned activity.")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
    expect(api.getLearned).toHaveBeenCalledTimes(2);
  });

  it("lists each belief with what it says and how sure it is", async () => {
    api.getLearned.mockResolvedValue({
      rows: [row(), row({ key: "model:grok-code/run-ms", title: "How long grok-code takes", says: "A run takes about 3.0 seconds.", evidence: 1, sure: 27, stage: "measuring" })],
      singleChips: 4,
      paused: false,
      trust: trust(),
    });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    expect(line("Suggestion cards").getByText("You take these about 8 times in 10.")).toBeVisible();
    expect(line("Suggestion cards").getByText("Seen 10 times · 54% sure · Sure enough to suggest")).toBeVisible();
    expect(line("How long grok-code takes").getByText("Seen once · 27% sure · A measurement")).toBeVisible();
    expect(screen.getByText("Plus counts for 4 single quick chips, which rank the chip rows.")).toBeVisible();
  });

  it("forgets one line and shows the list that comes back", async () => {
    api.getLearned.mockResolvedValue({ rows: [row(), row({ key: "skill:tidy", title: "Skill tidy" })], singleChips: 0, paused: false, trust: trust() });
    api.learnedAct.mockResolvedValue({ rows: [row({ key: "skill:tidy", title: "Skill tidy" })], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    await userEvent.click(line("Suggestion cards").getByRole("button", { name: "Forget" }));
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "forget", key: "card:suggestion" });
    expect(statusNote("Forgot Suggestion cards.")).toBeVisible();
    expect(screen.queryByRole("listitem", { name: "Suggestion cards" })).toBeNull();
    expect(line("Skill tidy").getByRole("button", { name: "Forget" })).toBeVisible();
  });

  it("marks a line wrong, which leaves it listed without buttons", async () => {
    api.getLearned.mockResolvedValue({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    api.learnedAct.mockResolvedValue({
      rows: [row({ says: "You said this is wrong. It is not counted or used.", evidence: 0, sure: 0, stage: "wrong" })],
      singleChips: 0,
      paused: false,
      trust: trust(),
    });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    await userEvent.click(line("Suggestion cards").getByRole("button", { name: "That's wrong" }));
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "wrong", key: "card:suggestion" });
    expect(line("Suggestion cards").getByText("Marked wrong")).toBeVisible();
    expect(line("Suggestion cards").queryByRole("button")).toBeNull();
  });

  it("asks before forgetting everything, and Cancel changes nothing", async () => {
    api.getLearned.mockResolvedValue({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    api.forgetLearnedPatterns.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    await userEvent.click(screen.getByRole("button", { name: "Forget learned patterns" }));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.forgetLearnedPatterns).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Forget learned patterns" }));
    await userEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Forget" }));
    expect(api.forgetLearnedPatterns).toHaveBeenCalledTimes(1);
    expect(statusNote("Learned patterns forgotten. Learners are back on default rules.")).toBeVisible();
    expect(screen.getByText(LEARNED_EMPTY)).toBeVisible();
  });

  it("makes a line the user's rule, which drops Always and the numbers", async () => {
    api.getLearned.mockResolvedValue({ rows: [row(), row({ key: "model:grok-code/run-ms", title: "How long grok-code takes", stage: "measuring" })], singleChips: 0, paused: false, trust: trust() });
    api.learnedAct.mockResolvedValue({
      rows: [row({ says: "You said this is always so. Nothing counts against it.", evidence: 100, sure: 100, stage: "pinned" })],
      singleChips: 0,
      paused: false,
      trust: trust(),
    });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    expect(line("How long grok-code takes").queryByRole("button", { name: "Always" })).toBeNull();
    await userEvent.click(line("Suggestion cards").getByRole("button", { name: "Always" }));
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "always", key: "card:suggestion" });
    expect(statusNote("Suggestion cards is your rule now.")).toBeVisible();
    expect(line("Suggestion cards").getByText("You said always")).toBeVisible();
    expect(line("Suggestion cards").queryByRole("button", { name: "Always" })).toBeNull();
    expect(line("Suggestion cards").getByRole("button", { name: "Forget" })).toBeVisible();
  });

  it("pauses and resumes learning", async () => {
    api.getLearned.mockResolvedValue({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    api.learnedAct.mockResolvedValueOnce({ rows: [row()], singleChips: 0, paused: true, trust: trust() }).mockResolvedValueOnce({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    await screen.findByRole("list", { name: "Learned" });
    expect(screen.queryByText(LEARNED_PAUSED)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Pause activity learning" }));
    expect(api.learnedAct).toHaveBeenLastCalledWith({ kind: "pause" });
    expect(screen.getByText(LEARNED_PAUSED)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Resume activity learning" }));
    expect(api.learnedAct).toHaveBeenLastCalledWith({ kind: "resume" });
    expect(screen.queryByText(LEARNED_PAUSED)).toBeNull();
    expect(screen.getByRole("button", { name: "Pause activity learning" })).toBeVisible();
  });

  it("sets how far an area may go and lists what it decided, newest first", async () => {
    const view = { rows: [], singleChips: 0, paused: false };
    api.getLearned.mockResolvedValue({ ...view, trust: trust() });
    api.learnedAct.mockResolvedValue({
      ...view,
      trust: trust({
        dials: [
          dial("settings", "Settings", "act"),
          dial("router", "Model choice", "offer", { went: 53, before: 90, trend: "worse", resting: true }),
        ],
        leftToday: 1,
        decisions: [
          { atMs: 1_800_000_060_000, title: "Skill tidy in the morning", did: "Did it", why: "It was sure, you said yes to this before, and it can be undone." },
          { atMs: 1_800_000_000_000, title: "Settings text size", did: "Asked", why: "This area is set to offer only." },
        ],
      }),
    });
    render(<Learned />);
    expect(await screen.findByLabelText("Settings")).toHaveValue("act");
    expect(screen.getByLabelText("Model choice")).toHaveValue("watch");
    expect(screen.getByText("It may make 5 more changes on its own today.")).toBeVisible();
    expect(screen.queryByText(TRUST_ASKING)).toBeNull();
    await userEvent.click(screen.getByText("Details"));
    expect(screen.getByText(DECISIONS_EMPTY)).toBeVisible();
    await userEvent.selectOptions(screen.getByLabelText("Model choice"), "Offer only");
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "trust", area: "router", dial: "offer" });
    expect(statusNote("Model choice is set to offer only.")).toBeVisible();
    expect(screen.getByLabelText("Model choice")).toHaveValue("offer");
    expect(screen.getByText("It may make 1 more change on its own today.")).toBeVisible();
    expect(screen.getByText("Model choice: 53% of what it offered or changed here went your way in the last four weeks, down from 90%. It asks first here for a month.")).toBeVisible();
    expect(screen.getByText(TRUST_RESTING)).toBeVisible();
    expect(screen.getByRole("button", { name: "Carry on" })).toBeVisible();
    const lines = within(screen.getByRole("list", { name: "Decisions" })).getAllByRole("listitem");
    expect(lines.map((li) => li.getAttribute("aria-label"))).toEqual(["Did it: Skill tidy in the morning", "Asked: Settings text size"]);
    expect(within(lines[1]).getByText("This area is set to offer only.")).toBeVisible();
  });

  it("words an area's score by its trend", () => {
    expect(scoreLine(dial("chips", "Quick chips", "act"))).toBeNull();
    expect(scoreLine(dial("chips", "Quick chips", "act", { went: 80 }))).toBe("80% of what it offered or changed here went your way in the last four weeks.");
    expect(scoreLine(dial("chips", "Quick chips", "act", { went: 80, before: 60, trend: "better" }))).toBe("80% of what it offered or changed here went your way in the last four weeks, up from 60%.");
    expect(scoreLine(dial("chips", "Quick chips", "act", { went: 80, before: 78, trend: "steady" }))).toBe("80% of what it offered or changed here went your way in the last four weeks.");
  });

  it("sets what matters most, keeping the other goals after it", async () => {
    const view = { rows: [], singleChips: 0, paused: false };
    const goals = [
      { goal: "cheapest" as const, label: "Lowest cost" },
      { goal: "quiet" as const, label: "Fewest interruptions" },
    ];
    api.getLearned.mockResolvedValue({ ...view, trust: trust({ goals }) });
    api.learnedAct.mockResolvedValue({ ...view, trust: trust({ goals: [goals[1], goals[0]] }) });
    render(<Learned />);
    expect(await screen.findByLabelText("What matters most")).toHaveValue("cheapest");
    await userEvent.selectOptions(screen.getByLabelText("What matters most"), "Fewest interruptions");
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "goals", goals: ["quiet", "cheapest"] });
    expect(statusNote("Fewest interruptions comes first now.")).toBeVisible();
    expect(screen.getByLabelText("What matters most")).toHaveValue("quiet");
    await userEvent.selectOptions(screen.getByLabelText("What matters most"), "Nothing set");
    expect(api.learnedAct).toHaveBeenLastCalledWith({ kind: "goals", goals: [] });
  });

  it("says why changes wait right now", () => {
    const clear = trust().now;
    expect(waitingLine(clear)).toBeNull();
    expect(waitingLine({ ...clear, onBattery: true })).toBeNull();
    expect(waitingLine({ ...clear, gaming: true, quiet: true })).toBe("A game is running, so changes wait.");
    expect(waitingLine({ ...clear, quiet: true })).toBe("It's quiet hours, so changes wait.");
    expect(waitingLine({ ...clear, busy: true })).toBe("You're in the middle of something, so changes wait.");
    expect(waitingLine({ ...clear, halted: true, gaming: true })).toBe("Halt is on, so changes wait.");
  });

  it("offers Carry on while everything asks first", async () => {
    const view = { rows: [], singleChips: 0, paused: false };
    api.getLearned.mockResolvedValue({ ...view, trust: trust({ askingFirst: true, leftToday: 0 }) });
    api.learnedAct.mockResolvedValue({ ...view, trust: trust() });
    render(<Learned />);
    expect(await screen.findByText(TRUST_ASKING)).toBeVisible();
    expect(screen.getByText("It has made all its changes for today, so it asks for the rest.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Carry on" }));
    expect(api.learnedAct).toHaveBeenCalledWith({ kind: "carryOn" });
    expect(screen.queryByText(TRUST_ASKING)).toBeNull();
    expect(screen.queryByRole("button", { name: "Carry on" })).toBeNull();
  });

  it("saves a backup and shows the fault report without reading the list again", async () => {
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.learnedSay.mockResolvedValueOnce("Saved a backup to learned-backup.json.").mockResolvedValueOnce("Nothing to report.");
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    await userEvent.click(screen.getByRole("button", { name: "Save a backup" }));
    expect(api.learnedSay).toHaveBeenLastCalledWith("backup");
    expect(screen.getByRole("status", { name: "Backup and report" })).toHaveTextContent("Saved a backup to learned-backup.json.");
    await userEvent.click(screen.getByRole("button", { name: "Show the fault report" }));
    expect(api.learnedSay).toHaveBeenLastCalledWith("report");
    expect(screen.getByRole("status", { name: "Backup and report" })).toHaveTextContent("Nothing to report.");
    expect(api.getLearned).toHaveBeenCalledTimes(1);
  });

  it("asks before taking in a backup, then shows the list that came with it", async () => {
    api.getLearned
      .mockResolvedValueOnce({ rows: [], singleChips: 0, paused: false, trust: trust() })
      .mockResolvedValueOnce({ rows: [row({ key: "skill:tidy", title: "Skill tidy" })], singleChips: 0, paused: false, trust: trust() });
    api.learnedSay.mockResolvedValue("Took in the backup.");
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    await userEvent.click(screen.getByRole("button", { name: "Take in a backup…" }));
    expect(api.learnedSay).not.toHaveBeenCalled();
    expect(screen.getByText(IMPORT_WARN)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Take in the backup" }));
    expect(api.learnedSay).toHaveBeenCalledWith("import");
    expect(await screen.findByRole("listitem", { name: "Skill tidy" })).toBeVisible();
    expect(screen.queryByText(IMPORT_WARN)).toBeNull();
    expect(screen.getByRole("status", { name: "Backup and report" })).toHaveTextContent("Took in the backup.");
  });

  it("shows why a put-back could not run", async () => {
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.learnedSay.mockRejectedValue("no reach");
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    await userEvent.click(screen.getByRole("button", { name: "Put back what was here" }));
    expect(api.learnedSay).toHaveBeenCalledWith("restore");
    expect(screen.getByRole("status", { name: "Backup and report" })).toHaveTextContent("no reach");
  });

  it("answers a waiting model-choice change with a yes or a no", async () => {
    const ask = { key: "rule:router/chat:default/order", title: "Router: which model goes first for chat:default", why: "This area is set to offer only." };
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust({ asks: [ask] }) });
    api.learnedAct.mockResolvedValueOnce({ rows: [], singleChips: 0, paused: false, trust: trust({ asks: [ask] }) }).mockResolvedValueOnce({ rows: [], singleChips: 0, paused: false, trust: trust() });
    render(<Learned />);
    const waiting = () => within(within(screen.getByRole("list", { name: "Waiting for your yes" })).getByRole("listitem", { name: ask.title }));
    await screen.findByRole("list", { name: "Waiting for your yes" });
    expect(waiting().getByText("This area is set to offer only.")).toBeVisible();
    await userEvent.click(waiting().getByRole("button", { name: "Yes" }));
    expect(api.learnedAct).toHaveBeenLastCalledWith({ kind: "answer", key: ask.key, yes: true });
    expect(statusNote(ASK_YES)).toBeVisible();
    await userEvent.click(waiting().getByRole("button", { name: "No" }));
    expect(api.learnedAct).toHaveBeenLastCalledWith({ kind: "answer", key: ask.key, yes: false });
    expect(statusNote(ASK_NO)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Waiting for your yes" })).toBeNull();
  });

  it("shows why when the list can't load", async () => {
    api.getLearned.mockRejectedValue("The learning files can't be read.");
    render(<Learned />);
    expect(await screen.findByRole("status")).toHaveTextContent("The learning files can't be read.");
  });

  it("surfaces active contextual learning loops and lets the user pause, forget, and undo them", async () => {
    const loopRow = sampleLoop();
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.getMemory.mockResolvedValue(memNotes([loopRow]));
    api.pauseMemoryRow.mockResolvedValue(
      memNotes([{ ...loopRow, paused: true }]),
    );
    api.forgetMemoryRow.mockResolvedValue(memNotes([]));
    api.undoForgetMemoryRow.mockResolvedValue(memNotes([{ ...loopRow, paused: true }]));

    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    const loopList = await screen.findByRole("list", { name: "Contextual learning loops" });
    expect(loopList).toHaveTextContent("Run lint, build, and tests in one pass");
    expect(loopList).toHaveTextContent("Check which command catches regressions fastest");

    await userEvent.click(
      screen.getByRole("button", { name: `Pause loop ${loopRow.text}` }),
    );
    expect(api.pauseMemoryRow).toHaveBeenCalledWith("ctx-loop-1", true);
    expect(
      await screen.findByRole("button", { name: `Resume loop ${loopRow.text}` }),
    ).toBeVisible();

    await userEvent.click(
      screen.getByRole("button", { name: `Forget loop ${loopRow.text}` }),
    );
    expect(api.forgetMemoryRow).toHaveBeenCalledWith("ctx-loop-1");
    expect(screen.queryByRole("list", { name: "Contextual learning loops" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Undo last forgotten Personal card" }));
    expect(api.undoForgetMemoryRow).toHaveBeenCalledWith(loopRow.id);
    expect(await screen.findByRole("button", { name: `Resume loop ${loopRow.text}` })).toBeVisible();
  });

  it("reloads after a Personal write and never brings back rows from a late read", async () => {
    const saved = sampleLoop();
    let finishOld!: (notes: MemoryNotes) => void;
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.getMemory.mockImplementationOnce(() => new Promise((resolve) => { finishOld = resolve; }));
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    const changed = { ...saved, text: "Corrected Personal card" };
    api.getMemory.mockResolvedValue(memNotes([changed, { ...saved, id: "proposed", proposed: true }]));
    await act(async () => { notifyPersonalChange(); });
    expect(await within(await screen.findByRole("list", { name: "Recent Growth activity" })).findByText("Corrected Personal card")).toBeVisible();
    await act(async () => { finishOld(memNotes([saved])); });
    expect(screen.queryByText(saved.text)).toBeNull();
    api.getMemory.mockResolvedValue(memNotes());
    await act(async () => { notifyPersonalChange(); });
    expect(screen.queryByText(changed.text)).toBeNull();
  });

  it("reports a Personal read failure and retries without clearing unrelated learning", async () => {
    const saved = sampleLoop();
    api.getLearned.mockResolvedValue({ rows: [row()], singleChips: 0, paused: false, trust: trust() });
    api.getMemory.mockRejectedValueOnce("Personal store unavailable").mockResolvedValue(memNotes([saved]));
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    expect(await screen.findByText(/Couldn't read Personal learning loops/)).toHaveTextContent("Personal store unavailable");
    expect(line("Suggestion cards").getByText(row().says)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Retry Personal learning loops" }));
    expect(await within(await screen.findByRole("list", { name: "Contextual learning loops" })).findByText(saved.text)).toBeVisible();
    expect(screen.queryByText(/Couldn't read Personal learning loops/)).toBeNull();
  });

  it("keeps an edit draft after a rejected Personal save and retries by keyboard", async () => {
    const saved = sampleLoop();
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.getMemory.mockResolvedValue(memNotes([saved]));
    api.editMemoryRow.mockRejectedValueOnce("Couldn't save").mockResolvedValue(memNotes([{ ...saved, text: "My corrected card", learned: "", continueLearning: "" }]));
    const user = userEvent.setup();
    render(<Learned />);
    await user.click(await screen.findByText("Details"));
    await user.click(await screen.findByRole("button", { name: `Edit loop ${saved.text}` }));
    const input = screen.getByRole("textbox", { name: `Steer ${saved.text}` });
    await user.clear(input);
    await user.type(input, "My corrected card{Enter}");
    expect(await screen.findByText("Couldn't save")).toBeVisible();
    expect(input).toHaveValue("My corrected card");
    await user.type(input, "{Enter}");
    expect(await screen.findByText("Correction saved in Personal.")).toBeVisible();
    expect(screen.queryByRole("list", { name: "Contextual learning loops" })).toBeNull();
    expect(api.editMemoryRow).toHaveBeenCalledTimes(2);
  });

  it("does not edit cards while Personal saving is off, but still lets the user stop recall", async () => {
    const saved = sampleLoop();
    api.getLearned.mockResolvedValue({ rows: [], singleChips: 0, paused: false, trust: trust() });
    api.getMemory.mockResolvedValue({ ...memNotes([saved]), writesOn: false });
    render(<Learned />);
    await userEvent.click(await screen.findByText("Details"));
    expect(await screen.findByRole("button", { name: `Edit loop ${saved.text}` })).toBeDisabled();
    expect(screen.getByRole("button", { name: `Pause loop ${saved.text}` })).toBeEnabled();
    expect(screen.getByRole("button", { name: `Forget loop ${saved.text}` })).toBeEnabled();
  });

  it("keeps How far it may go and Waiting for your yes visible by default while loops, decisions, and backup/report wait under closed Details", async () => {
    const ask = {
      key: "rule:router/chat:default/order",
      title: "Router: which model goes first for chat:default",
      why: "This area is set to offer only.",
    };
    const loopRow: MemoryNotes["rows"][number] = {
      id: "ctx-loop-1",
      text: "Verify builds with full test runs",
      source: "reflected from chat",
      updated: "2026-12-02T00:00:00Z",
      proposed: false,
      paused: false,
      group: "How you like things done",
      corrects: "",
      category: "workflow",
      aliases: [],
      whySaved: "User rejects unverified edits",
      learned: "Run lint and tests in one pass",
      continueLearning: "Check fast commands",
    };
    api.getLearned.mockResolvedValue({
      rows: [row()],
      singleChips: 0,
      paused: false,
      trust: trust({ asks: [ask] }),
    });
    api.getMemory.mockResolvedValue(memNotes([loopRow]));

    render(<Learned />);
    expect(await screen.findByRole("heading", { name: "How far it may go" })).toBeVisible();
    expect(screen.getByText(TRUST_NOTE)).toBeVisible();
    expect(screen.getByLabelText("Settings")).toBeVisible();
    expect(screen.getByLabelText("What matters most")).toBeVisible();

    expect(screen.getByRole("heading", { name: "Waiting for your yes" })).toBeVisible();
    expect(screen.getByText(ASKS_NOTE)).toBeVisible();
    expect(screen.getByRole("listitem", { name: ask.title })).toBeVisible();

    const summary = screen.getByText("Details");
    const details = summary.closest("details") as HTMLDetailsElement;
    expect(details).not.toBeNull();
    expect(details.open).toBe(false);
    expect(screen.getByRole("heading", { name: "Active learning loops", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("heading", { name: "What it decided", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("heading", { name: "Backup and report", hidden: true })).not.toBeVisible();

    await userEvent.click(summary);
    expect(details.open).toBe(true);
    expect(screen.getByText(LOOPS_NOTE)).toBeVisible();
    expect(screen.getByText(DECISIONS_EMPTY)).toBeVisible();
    expect(screen.getByText(CARRY_NOTE)).toBeVisible();
  });
});
