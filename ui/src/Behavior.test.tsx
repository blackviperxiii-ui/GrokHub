import { Activity } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Behavior as Shape, BehaviorPage, MemoryNotes, PersonalGroupKey } from "./api";

const api = vi.hoisted(() => ({
  getBehavior: vi.fn<() => Promise<BehaviorPage>>(),
  saveBehavior: vi.fn<(closeToTray: boolean, behavior: Shape) => Promise<BehaviorPage>>(),
  getMemory: vi.fn<() => Promise<MemoryNotes>>(),
  editMemoryRow: vi.fn<(id: string, text: string) => Promise<MemoryNotes>>(),
  pauseMemoryRow: vi.fn<(id: string, paused: boolean) => Promise<MemoryNotes>>(),
  addPersonalFact: vi.fn<(text: string, group: PersonalGroupKey) => Promise<MemoryNotes>>(),
  setMemoryWrites: vi.fn<(on: boolean) => Promise<MemoryNotes>>(),
}));

vi.mock("./api", () => api);

import {
  AUTOCOMPLETE_NOTE,
  Behavior,
  COMPOSER_GLOW_NOTE,
  LANE_NOTE,
  SCHEDULE_NOTE,
  SUGGESTIONS_NOTE,
} from "./Behavior";

const OFF: Shape = {
  autocomplete: false,
  composerGlow: false,
  suggestions: true,
  quietStart: "",
  quietEnd: "",
  dailyTokenBudget: 0,
  lane: "coding",
};

function page(over: Partial<Shape> = {}, closeToTray = true): BehaviorPage {
  return {
    closeToTray,
    behavior: { ...OFF, ...over },
    budgets: [
      { value: 0, label: "Off" },
      { value: 1000000, label: "1.0M tokens a day" },
    ],
  };
}

/** The page as Settings holds it: mounted once, hidden while another tab shows. */
function Shown({ shown }: { shown: boolean }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <Behavior tray={false} />
    </Activity>
  );
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));

describe("Behavior", () => {
  beforeEach(() => {
    api.getBehavior.mockReset().mockResolvedValue(page());
    api.saveBehavior.mockReset();
    api.getMemory.mockReset().mockRejectedValue("not-loaded");
    api.editMemoryRow.mockReset();
    api.pauseMemoryRow.mockReset();
    api.addPersonalFact.mockReset();
    api.setMemoryWrites.mockReset();
  });

  it("starts with autocomplete and quiet hours off, without a daily budget cap", async () => {
    render(<Behavior tray />);
    expect(await screen.findByLabelText("Sentence autocomplete")).not.toBeChecked();
    expect(screen.queryByLabelText("Daily token budget")).toBeNull();
    expect(screen.getByLabelText("Quiet hours start")).toHaveValue("");
    expect(screen.getByLabelText("Quiet hours end")).toHaveValue("");
    expect(screen.queryByLabelText("Pause scheduled work over budget")).toBeNull();
    expect(screen.getByText(SCHEDULE_NOTE)).toBeInTheDocument();
    expect(screen.getByText(AUTOCOMPLETE_NOTE)).toBeInTheDocument();
    expect(AUTOCOMPLETE_NOTE).not.toMatch(/doesn't show|don't show/i);
  });

  it("suggestions start on, and turning them off saves at once", async () => {
    api.saveBehavior.mockResolvedValueOnce(page({ suggestions: false }));
    render(<Behavior tray />);
    const toggle = await screen.findByLabelText("Suggestions");
    expect(toggle).toBeChecked();
    expect(screen.getByText(SUGGESTIONS_NOTE)).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, suggestions: false });
    expect(await screen.findByLabelText("Suggestions")).not.toBeChecked();
  });

  it("suggestions lean toward Coding until Life is picked, which saves at once", async () => {
    api.saveBehavior.mockResolvedValueOnce(page({ lane: "life" }));
    render(<Behavior tray />);
    const lane = await screen.findByLabelText("Suggestions lean toward");
    expect(lane).toHaveValue("coding");
    expect(screen.getByText(LANE_NOTE)).toBeInTheDocument();
    await userEvent.selectOptions(lane, "life");
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, lane: "life" });
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
    expect(screen.getByLabelText("Suggestions lean toward")).toHaveValue("life");
  });

  it("hides the lean while suggestions are off, and the web app reads it as text", async () => {
    api.getBehavior.mockResolvedValue(page({ suggestions: false, lane: "life" }));
    const off = render(<Behavior tray />);
    await screen.findByLabelText("Suggestions");
    expect(screen.queryByLabelText("Suggestions lean toward")).toBeNull();
    off.unmount();
    api.getBehavior.mockResolvedValue(page({ lane: "life" }));
    render(<Behavior tray={false} readOnly />);
    const term = await screen.findByText("Suggestions lean toward");
    expect(term.nextElementSibling).toHaveTextContent("Life");
  });

  it("each toggle saves at once", async () => {
    const onCloseToTray = vi.fn();
    api.saveBehavior.mockResolvedValueOnce(page({ autocomplete: true }));
    render(<Behavior tray onCloseToTray={onCloseToTray} />);
    await userEvent.click(await screen.findByLabelText("Sentence autocomplete"));
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, autocomplete: true });
    expect(await screen.findByLabelText("Sentence autocomplete")).toBeChecked();

    api.saveBehavior.mockResolvedValueOnce(page({ autocomplete: true }, false));
    await userEvent.click(screen.getByLabelText(/keeps Nyx Agent in the tray/));
    expect(api.saveBehavior).toHaveBeenLastCalledWith(false, { ...OFF, autocomplete: true });
    expect(onCloseToTray).toHaveBeenCalledWith(false);
    expect(screen.queryByLabelText("Daily token budget")).toBeNull();
    expect(screen.queryByLabelText("Pause scheduled work over budget")).toBeNull();
  });

  it("composer glow starts off and saves at once", async () => {
    render(<Behavior tray onCloseToTray={() => {}} />);
    const glow = await screen.findByLabelText("Composer glow");
    expect(glow).not.toBeChecked();
    expect(COMPOSER_GLOW_NOTE).toBe("Soft light around the composer while a reply comes in. Off by default.");
    expect(screen.getByText(COMPOSER_GLOW_NOTE)).toBeVisible();
    api.saveBehavior.mockResolvedValueOnce(page({ composerGlow: true }));
    await userEvent.click(glow);
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, composerGlow: true });
    expect(await screen.findByLabelText("Composer glow")).toBeChecked();
  });

  it("saves quiet hours and shows a refusal", async () => {
    api.saveBehavior.mockRejectedValueOnce("Set both times, or clear both for no quiet hours.");
    render(<Behavior tray={false} />);
    await userEvent.type(await screen.findByLabelText("Quiet hours start"), "22:00");
    await userEvent.click(screen.getByRole("button", { name: "Save quiet hours" }));
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, quietStart: "22:00", quietEnd: "" });
    expect(await screen.findByText("Set both times, or clear both for no quiet hours.")).toBeInTheDocument();

    api.saveBehavior.mockResolvedValueOnce(page({ quietStart: "22:00", quietEnd: "07:00" }));
    await userEvent.type(screen.getByLabelText("Quiet hours end"), "07:00");
    await userEvent.click(screen.getByRole("button", { name: "Save quiet hours" }));
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, quietStart: "22:00", quietEnd: "07:00" });
    expect(await screen.findByText("Quiet hours saved.")).toBeInTheDocument();
    expect(screen.queryByLabelText(/in the tray/)).toBeNull();
  });

  it("keeps an unsaved quiet hour when the page shows again, and refreshes the one left alone", async () => {
    const view = render(<Shown shown />);
    fireEvent.change(await screen.findByLabelText("Quiet hours start"), { target: { value: "22:00" } });
    api.getBehavior.mockResolvedValue(page({ quietStart: "08:00", quietEnd: "09:00", autocomplete: true }));
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.getByLabelText("Quiet hours start")).toHaveValue("22:00");
    expect(screen.getByLabelText("Quiet hours end")).toHaveValue("09:00");
    expect(screen.getByLabelText("Sentence autocomplete")).toBeChecked();
  });

  it("untouched quiet hours take the saved ones when the page shows again", async () => {
    const view = render(<Shown shown />);
    expect(await screen.findByLabelText("Quiet hours start")).toHaveValue("");
    api.getBehavior.mockResolvedValue(page({ quietStart: "08:00", quietEnd: "09:00" }));
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(screen.getByLabelText("Quiet hours start")).toHaveValue("08:00"));
    expect(screen.getByLabelText("Quiet hours end")).toHaveValue("09:00");
  });

  it("the web app sees the choices with nothing to change them", async () => {
    api.getBehavior.mockResolvedValue(page({ quietStart: "22:00", quietEnd: "07:00" }));
    render(<Behavior tray readOnly />);
    expect(await screen.findByText("22:00–07:00")).toBeInTheDocument();
    expect(screen.queryByText("Daily token budget")).toBeNull();
    expect(screen.getByText("Composer glow").nextElementSibling).toHaveTextContent("Off");
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByRole("combobox")).toBeNull();
  });

  it("surfaces active learning loops alongside behavioral settings and lets users steer them", async () => {
    const loopRow: MemoryNotes["rows"][number] = {
      id: "beh-loop-1",
      text: "Prefer direct execution over planning-only pauses",
      source: "reflected from chat",
      updated: "2026-12-02T00:00:00Z",
      proposed: false,
      paused: false,
      group: "How you like things done",
      corrects: "",
      category: "workflow",
      aliases: [],
      whySaved: "User prefers shipping verified fixes",
      learned: "Run verification commands right after editing",
      continueLearning: "Track fastest Rust & Vitest loops",
    };
    const mem = (rows: MemoryNotes["rows"], writesOn = true): MemoryNotes => ({
      global: "",
      workspace: "",
      globalPath: "/cfg/memory/MEMORY.md",
      workspacePath: "/ws/MEMORY.md",
      amr: true,
      writesOn,
      rows,
      cleanup: null,
    });
    api.getMemory.mockResolvedValue(mem([loopRow]));
    api.pauseMemoryRow.mockResolvedValue(mem([{ ...loopRow, paused: true }]));
    api.addPersonalFact.mockResolvedValue(
      mem([
        loopRow,
        {
          ...loopRow,
          id: "beh-loop-2",
          text: "Always check dark and light themes",
          learned: "",
          continueLearning: "Verify contrast on both themes",
        },
      ]),
    );
    api.setMemoryWrites.mockResolvedValue(mem([loopRow], false));

    render(<Behavior tray />);
    const section = await screen.findByRole("region", { name: "Habit and learning loops" });
    expect(section).toHaveTextContent("Run verification commands right after editing");
    expect(section).toHaveTextContent("Track fastest Rust & Vitest loops");

    await userEvent.click(
      screen.getByRole("button", {
        name: "Pause habit loop Prefer direct execution over planning-only pauses",
      }),
    );
    expect(api.pauseMemoryRow).toHaveBeenCalledWith("beh-loop-1", true);
    expect(await screen.findByText("Paused habit loop.")).toBeVisible();

    await userEvent.type(
      screen.getByLabelText("Add a habit or workflow rule"),
      "Always check dark and light themes",
    );
    await userEvent.click(screen.getByRole("button", { name: "Add rule" }));
    expect(api.addPersonalFact).toHaveBeenCalledWith(
      "Always check dark and light themes",
      "thinking",
    );
    expect(await screen.findByText("Added habit rule.")).toBeVisible();

    await userEvent.click(screen.getByRole("switch", { name: "Adapt from contextual learning" }));
    expect(api.setMemoryWrites).toHaveBeenCalledWith(false);
    expect(await screen.findByText("Contextual learning paused.")).toBeVisible();
  });
});
