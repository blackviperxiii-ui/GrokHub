import { Activity } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Behavior as Shape, BehaviorPage } from "./api";

const api = vi.hoisted(() => ({
  getBehavior: vi.fn<() => Promise<BehaviorPage>>(),
  saveBehavior: vi.fn<(closeToTray: boolean, behavior: Shape) => Promise<BehaviorPage>>(),
  getMemory: vi.fn(),
  getCustomChips: vi.fn(() => Promise.resolve([])),
  setCustomChips: vi.fn((chips: unknown) => Promise.resolve(chips)),
}));

vi.mock("./api", () => api);
vi.mock("./SelfImprove", () => ({ SelfImprove: () => null }));

import {
  AUTOCOMPLETE_NOTE,
  Behavior,
  COMPOSER_GLOW_NOTE,
  LANE_NOTE,
  SCHEDULE_NOTE,
  SEND_REPLY_CHIPS_NOTE,
  SUGGESTIONS_NOTE,
} from "./Behavior";

const OFF: Shape = {
  autocomplete: false,
  composerGlow: false,
  sendReplyChips: false,
  suggestions: true,
  quietStart: "",
  quietEnd: "",
  lane: "coding",
};

function page(over: Partial<Shape> = {}, closeToTray = true): BehaviorPage {
  return {
    closeToTray,
    behavior: { ...OFF, ...over },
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
    api.getMemory.mockReset();
    api.getCustomChips.mockReset().mockResolvedValue([]);
    api.setCustomChips.mockReset().mockImplementation((chips) => Promise.resolve(chips));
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
    expect(await screen.findByText("Suggestions preference saved")).toBeInTheDocument();
    expect(screen.getByLabelText("Suggestions lean toward")).toHaveValue("life");
  });

  it("a reply's suggestions go in the box first until sending on click is turned on", async () => {
    api.saveBehavior.mockResolvedValueOnce(page({ sendReplyChips: true }));
    const { unmount } = render(<Behavior tray />);
    const toggle = await screen.findByLabelText("Send reply suggestions on click");
    expect(toggle).not.toBeChecked();
    expect(screen.getByText(SEND_REPLY_CHIPS_NOTE)).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(api.saveBehavior).toHaveBeenLastCalledWith(true, { ...OFF, sendReplyChips: true });
    await waitFor(() => expect(screen.getByLabelText("Send reply suggestions on click")).toBeChecked());
    // The switch itself shows it was saved; only a failure says more.
    expect(screen.queryByText(/saved/i)).toBeNull();
    api.saveBehavior.mockRejectedValueOnce(new Error("settings file is locked"));
    await userEvent.click(screen.getByLabelText("Send reply suggestions on click"));
    expect(await screen.findByRole("alert")).toHaveTextContent("settings file is locked");
    unmount();
    api.getBehavior.mockResolvedValue(page({ suggestions: false }));
    render(<Behavior tray />);
    await screen.findByLabelText("Suggestions");
    expect(screen.queryByLabelText("Send reply suggestions on click")).toBeNull();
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

  it("keeps a pending chat change when close to tray is queued", async () => {
    let resolveChat!: (saved: BehaviorPage) => void;
    api.saveBehavior
      .mockImplementationOnce(() => new Promise<BehaviorPage>((resolve) => { resolveChat = resolve; }))
      .mockImplementationOnce(async (closeToTray, behavior) => ({ closeToTray, behavior }));
    const onCloseToTray = vi.fn();
    render(<Behavior tray onCloseToTray={onCloseToTray} />);
    const autocomplete = await screen.findByLabelText("Sentence autocomplete");
    const tray = screen.getByLabelText(/keeps Nyx Agent in the tray/);
    await userEvent.click(autocomplete);
    expect(api.saveBehavior).toHaveBeenCalledWith(true, { ...OFF, autocomplete: true });
    await userEvent.click(tray);
    // The tray save was queued against the old rendered page while chat is still saving.
    expect(api.saveBehavior).toHaveBeenCalledTimes(1);
    expect(autocomplete).not.toBeChecked();
    await act(async () => { resolveChat(page({ autocomplete: true })); });

    await waitFor(() => expect(api.saveBehavior).toHaveBeenLastCalledWith(false, { ...OFF, autocomplete: true }));
    expect(autocomplete).toBeChecked();
    expect(tray).not.toBeChecked();
    expect(onCloseToTray).toHaveBeenCalledWith(false);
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
    expect(await screen.findByText("Quiet hours saved")).toBeInTheDocument();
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

  it("leaves habit and learning loops to Memory, with no second copy of its controls", async () => {
    render(<Behavior tray />);
    await screen.findByLabelText("Sentence autocomplete");
    expect(api.getMemory).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Habit and learning loops" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Adapt from contextual learning" })).toBeNull();
    expect(screen.queryByLabelText("Add a habit or workflow rule")).toBeNull();
    expect(screen.queryByRole("button", { name: "Add rule" })).toBeNull();
  });

  it("counts the controls it keeps and verifies the split groups, settings key set, and defaults", async () => {
    api.saveBehavior.mockResolvedValueOnce(page({ autocomplete: true }));
    render(<Behavior tray />);
    await screen.findByLabelText("Sentence autocomplete");

    expect(screen.getByRole("heading", { name: "Chat & writing" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Notifications & quiet hours" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Housekeeping (automatic)" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "Action backups" })).toBeNull();

    expect(screen.getAllByRole("switch")).toHaveLength(6);
    expect(screen.getAllByRole("combobox")).toHaveLength(2);
    expect(screen.getByRole("combobox", { name: "Activity log" })).toHaveValue("all");
    expect(screen.getByLabelText("Quiet hours start")).toBeVisible();
    expect(screen.getByLabelText("Quiet hours end")).toBeVisible();
    expect(screen.getByRole("button", { name: "Save quiet hours" })).toBeVisible();

    await userEvent.click(screen.getByLabelText("Sentence autocomplete"));
    const [savedTray, savedBehavior] = api.saveBehavior.mock.calls[0];
    expect(savedTray).toBe(true);
    expect(Object.keys(savedBehavior).sort()).toEqual([
      "autocomplete",
      "composerGlow",
      "lane",
      "quietEnd",
      "quietStart",
      "sendReplyChips",
      "suggestions",
    ]);
    expect(savedBehavior).toEqual({
      autocomplete: true,
      composerGlow: false,
      lane: "coding",
      quietEnd: "",
      quietStart: "",
      sendReplyChips: false,
      suggestions: true,
    });
    expect(await screen.findByText("Sentence autocomplete saved")).toBeVisible();
  });

  it("shows a named toast on toggle and an inline alert error when saving fails", async () => {
    api.saveBehavior
      .mockResolvedValueOnce(page({ composerGlow: true }))
      .mockRejectedValueOnce(new Error("settings file is locked"));
    render(<Behavior tray />);

    await userEvent.click(await screen.findByLabelText("Composer glow"));
    expect(await screen.findByText("Composer glow saved")).toBeVisible();

    await userEvent.click(screen.getByLabelText("Sentence autocomplete"));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("settings file is locked");
  });
});
