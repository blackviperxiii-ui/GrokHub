import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RunResult } from "./api";
import type { RoutineRow } from "./routinesApi";

const shell = vi.hoisted(() => ({ desktop: true }));

vi.mock("./transport", () => ({ inShell: () => shell.desktop }));

const api = vi.hoisted(() => ({
  listRoutines: vi.fn<() => Promise<RoutineRow[]>>(),
  setRoutineOn: vi.fn<(name: string, on: boolean) => Promise<RoutineRow[]>>(),
  allowRoutine: vi.fn<(name: string, hash: string) => Promise<RoutineRow[]>>(),
  revokeRoutine: vi.fn<(name: string) => Promise<RoutineRow[]>>(),
  undoRoutine: vi.fn<(name: string) => Promise<string>>(),
  runRoutineNow: vi.fn<(name: string) => Promise<RunResult>>(),
  applyRoutineFix: vi.fn<(name: string) => Promise<string>>(),
  dismissRoutineFix: vi.fn<(name: string) => Promise<RoutineRow[]>>(),
  claimRoutineOwnership: vi.fn<(name: string) => Promise<number>>(),
}));
vi.mock("./routinesApi", () => api);

import { Routines, ROUTINES_EMPTY, consentLine, runsLine, runsOnLine } from "./Routines";

function row(over: Partial<RoutineRow> = {}): RoutineRow {
  return {
    name: "greet",
    about: "Says hi",
    triggers: ["weekdays 07:30", "chat"],
    steps: 2,
    changes: ["say: run_terminal_command"],
    changeDetails: ['say: run_terminal_command {"command":"echo {{inputs.who}}"}'],
    hash: "4f2a",
    consent: "not_allowed",
    on: true,
    runs: 0,
    modelCalls: 0,
    lastAtMs: null,
    lastOk: null,
    lastLine: null,
    problems: [],
    fix: null,
    ...over,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  shell.desktop = true;
  api.listRoutines.mockResolvedValue([row()]);
});

describe("Routines", () => {
  it("shows what starts a routine, its consent and that it hasn't run", async () => {
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    expect(card.getByText("Says hi")).toBeInTheDocument();
    expect(card.getByText("weekdays 07:30 · chat · 2 steps")).toBeInTheDocument();
    expect(
      card.getByText("Changes things (say: run_terminal_command). Those steps won't run until you allow them."),
    ).toBeInTheDocument();
    expect(card.getByText("Not run yet.")).toBeInTheDocument();
    expect(card.getByRole("switch")).toHaveAttribute("aria-checked", "true");
  });

  it("allows changes only after a click and a confirm", async () => {
    api.allowRoutine.mockResolvedValue([row({ consent: "allowed" })]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    // Enter on the focused button opens nothing.
    card.getByRole("button", { name: "Allow changes…" }).focus();
    await user.keyboard("{Enter}");
    expect(card.queryByRole("group", { name: "Allow greet to change things?" })).toBeNull();

    await user.click(card.getByRole("button", { name: "Allow changes…" }));
    // Each step shows with its arguments before the person allows it.
    expect(card.getByText('say: run_terminal_command {"command":"echo {{inputs.who}}"}')).toBeInTheDocument();
    const confirm = within(card.getByRole("group", { name: "Allow greet to change things?" }));
    await user.click(confirm.getByRole("button", { name: "Allow" }));
    // The routine as listed goes back, so an edit since the list isn't allowed.
    expect(api.allowRoutine).toHaveBeenCalledWith("greet", "4f2a");
    expect(await card.findByText("Allowed to change things: say: run_terminal_command.")).toBeInTheDocument();
    expect(card.getByRole("button", { name: "Take back" })).toBeInTheDocument();
  });

  it("loads the list again when Allow finds the routine changed", async () => {
    api.allowRoutine.mockRejectedValue("greet changed since its steps were shown. Look over them again, then allow it.");
    api.listRoutines
      .mockResolvedValueOnce([row()])
      .mockResolvedValueOnce([row({ changeDetails: ['say: run_terminal_command {"command":"rm -r notes"}'], hash: "9c1e" })]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Allow changes…" }));
    await user.click(
      within(card.getByRole("group", { name: "Allow greet to change things?" })).getByRole("button", { name: "Allow" }),
    );
    expect(
      await card.findByText("greet changed since its steps were shown. Look over them again, then allow it."),
    ).toBeInTheDocument();
    // The next Allow shows the new steps and sends the new hash.
    await user.click(card.getByRole("button", { name: "Allow changes…" }));
    expect(card.getByText('say: run_terminal_command {"command":"rm -r notes"}')).toBeInTheDocument();
    await user.click(
      within(card.getByRole("group", { name: "Allow greet to change things?" })).getByRole("button", { name: "Allow" }),
    );
    expect(api.allowRoutine).toHaveBeenLastCalledWith("greet", "9c1e");
  });

  it("shows runs on another device and offers Run on this device", async () => {
    api.listRoutines.mockResolvedValue([
      row({ name: "remote-job", runsHere: false, ownerDeviceName: "Laptop", on: true }),
    ]);
    api.claimRoutineOwnership.mockResolvedValue(2);
    api.listRoutines
      .mockResolvedValueOnce([
        row({ name: "remote-job", runsHere: false, ownerDeviceName: "Laptop", on: true }),
      ])
      .mockResolvedValueOnce([
        row({
          name: "remote-job",
          runsHere: false,
          ownerDeviceName: "Laptop",
          ownershipPending: true,
          on: true,
        }),
      ]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "remote-job" }));
    expect(card.getByText("Runs on Laptop")).toBeInTheDocument();
    expect(card.getByRole("switch")).toBeDisabled();
    expect(card.queryByRole("button", { name: "Run now" })).toBeNull();
    await user.click(card.getByRole("button", { name: "Run on this device" }));
    expect(api.claimRoutineOwnership).toHaveBeenCalledWith("remote-job");
    expect(await card.findByText("Waiting for Laptop to hand off")).toBeInTheDocument();
    expect(card.getByRole("button", { name: "Waiting for owner…" })).toBeDisabled();
  });

  it("switches a routine off", async () => {
    api.setRoutineOn.mockResolvedValue([row({ on: false })]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("switch"));
    expect(api.setRoutineOn).toHaveBeenCalledWith("greet", false);
    expect(card.getByRole("switch")).toHaveAttribute("aria-checked", "false");
  });

  it("runs now and shows the report, then the new counts", async () => {
    api.runRoutineNow.mockResolvedValue({ text: "say: hi\n\nhi", error: "", stop: "routine" });
    api.listRoutines
      .mockResolvedValueOnce([row()])
      .mockResolvedValueOnce([row({ runs: 1, lastAtMs: Date.now(), lastOk: true, lastLine: "hi" })]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Run now" }));
    expect(api.runRoutineNow).toHaveBeenCalledWith("greet");
    expect(await card.findByText("1 run, 0 model calls. Last just now, finished.")).toBeInTheDocument();
    expect(card.getByText(/say: hi/)).toBeInTheDocument();
  });

  it("undoes the newest change after a confirm", async () => {
    api.undoRoutine.mockResolvedValue("Removed the routine greet. Its text is kept in the change history.");
    api.listRoutines.mockResolvedValueOnce([row()]).mockResolvedValueOnce([]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Undo…" }));
    await user.click(
      within(card.getByRole("group", { name: "Undo the newest change to greet?" })).getByRole("button", {
        name: "Undo",
      }),
    );
    expect(api.undoRoutine).toHaveBeenCalledWith("greet");
    expect(
      await screen.findByText("Removed the routine greet. Its text is kept in the change history."),
    ).toBeInTheDocument();
    expect(screen.getByText(ROUTINES_EMPTY)).toBeInTheDocument();
  });

  it("lists a broken routine with its problem and no Run now", async () => {
    api.listRoutines.mockResolvedValue([
      row({ name: "broken", consent: null, triggers: [], steps: 0, changes: [], changeDetails: [], hash: null, problems: ["step x: no tool named no_such_tool"] }),
    ]);
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "broken" }));
    expect(card.getByRole("alert")).toHaveTextContent("Can't run: step x: no tool named no_such_tool");
    expect(card.queryByRole("button", { name: "Run now" })).toBeNull();
  });

  it("stays away when the list isn't served", async () => {
    shell.desktop = false;
    api.listRoutines.mockRejectedValue(new Error("not served"));
    const { container } = render(<Routines />);
    await Promise.resolve();
    await Promise.resolve();
    expect(container).toBeEmptyDOMElement();
  });

  it("shows Try again when loading fails on desktop and recovers on retry", async () => {
    api.listRoutines.mockRejectedValueOnce("routines folder unreadable").mockResolvedValueOnce([row()]);
    render(<Routines />);
    expect(await screen.findByRole("alert")).toHaveTextContent("routines folder unreadable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("listitem", { name: "greet" })).toBeVisible();
  });
});

describe("polling and errors", () => {
  afterEach(() => {
    vi.useRealTimers();
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
  });

  function setVisibility(state: "visible" | "hidden") {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
    document.dispatchEvent(new Event("visibilitychange"));
  }

  it("loads and polls only while the tab is active and the window is visible", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const view = render(<Routines active={false} />);
    await act(async () => vi.advanceTimersByTime(120_000));
    expect(api.listRoutines).not.toHaveBeenCalled();

    view.rerender(<Routines active />);
    expect(await screen.findByRole("listitem", { name: "greet" })).toBeInTheDocument();
    expect(api.listRoutines).toHaveBeenCalledTimes(1);
    await act(async () => vi.advanceTimersByTime(60_000));
    expect(api.listRoutines).toHaveBeenCalledTimes(2);

    act(() => setVisibility("hidden"));
    await act(async () => vi.advanceTimersByTime(180_000));
    expect(api.listRoutines).toHaveBeenCalledTimes(2);
    act(() => setVisibility("visible"));
    expect(api.listRoutines).toHaveBeenCalledTimes(3);

    view.rerender(<Routines active={false} />);
    await act(async () => vi.advanceTimersByTime(180_000));
    expect(api.listRoutines).toHaveBeenCalledTimes(3);
  });

  it("keeps a run's report when the list refresh after it fails", async () => {
    api.runRoutineNow.mockResolvedValue({ text: "say: hi\n\nhi", error: "", stop: "routine" });
    api.listRoutines.mockResolvedValueOnce([row()]).mockRejectedValueOnce(new Error("routines folder busy"));
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Run now" }));
    expect(await card.findByText("routines folder busy")).toBeInTheDocument();
    expect(card.getByText(/say: hi/)).toBeInTheDocument();
    expect(card.getByRole("button", { name: "Run now" })).toBeEnabled();
  });

  it("shows a failed run and a failed load as plain sentences", async () => {
    api.runRoutineNow.mockRejectedValue(new Error("step say failed"));
    const user = userEvent.setup();
    const view = render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Run now" }));
    expect(await card.findByText("step say failed")).toBeInTheDocument();
    expect(screen.queryByText(/Error: step say failed/)).toBeNull();
    view.unmount();

    api.listRoutines.mockRejectedValueOnce(new Error("routines folder unreadable"));
    render(<Routines />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/^routines folder unreadable$/);
  });

  it("submits the snapshotted hash and details when a poll updates the routine during Allow confirmation", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    api.listRoutines
      .mockResolvedValueOnce([row({ hash: "hash-v1", changeDetails: ['say: run_terminal_command {"command":"echo v1"}'] })])
      .mockResolvedValueOnce([row({ hash: "hash-v2", changeDetails: ['say: run_terminal_command {"command":"echo v2"}'] })]);
    api.allowRoutine.mockResolvedValue([row({ consent: "allowed", hash: "hash-v1" })]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Allow changes…" }));
    expect(card.getByText('say: run_terminal_command {"command":"echo v1"}')).toBeInTheDocument();

    await act(async () => vi.advanceTimersByTime(60_000));
    expect(api.listRoutines).toHaveBeenCalledTimes(2);
    expect(card.getByText('say: run_terminal_command {"command":"echo v1"}')).toBeInTheDocument();
    expect(card.queryByText('say: run_terminal_command {"command":"echo v2"}')).toBeNull();

    await user.click(
      within(card.getByRole("group", { name: "Allow greet to change things?" })).getByRole("button", { name: "Allow" }),
    );
    expect(api.allowRoutine).toHaveBeenCalledWith("greet", "hash-v1");
  });
});

describe("suggested fixes", () => {
  const fix = { step: "read", before: '{"target_file":"notes.txt"}', after: '{"target_file":"in/notes.txt"}', seen: 3 };

  it("shows the fix and applies it after a click and a confirm", async () => {
    api.listRoutines.mockResolvedValueOnce([row({ fix })]).mockResolvedValueOnce([row()]);
    api.applyRoutineFix.mockResolvedValue("Fixed step read in greet.");
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    const block = within(card.getByRole("group", { name: "Suggested fix for greet" }));
    expect(
      block.getByText("The same repair to step read worked in 3 runs. Make it part of the routine?"),
    ).toBeInTheDocument();
    expect(block.getByText(/Fixed: \{"target_file":"in\/notes.txt"\}/)).toBeInTheDocument();
    // Enter on the focused button opens nothing.
    card.getByRole("button", { name: "Apply fix…" }).focus();
    await user.keyboard("{Enter}");
    expect(card.queryByRole("group", { name: "Fix step read in greet?" })).toBeNull();
    await user.click(card.getByRole("button", { name: "Apply fix…" }));
    await user.click(
      within(card.getByRole("group", { name: "Fix step read in greet?" })).getByRole("button", { name: "Fix" }),
    );
    expect(api.applyRoutineFix).toHaveBeenCalledWith("greet");
    expect(await card.findByText("Fixed step read in greet.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Suggested fix for greet" })).toBeNull();
  });

  it("dismisses a fix after confirmation", async () => {
    api.listRoutines.mockResolvedValue([row({ fix })]);
    api.dismissRoutineFix.mockResolvedValue([row()]);
    const user = userEvent.setup();
    render(<Routines />);
    const card = within(await screen.findByRole("listitem", { name: "greet" }));
    await user.click(card.getByRole("button", { name: "Dismiss fix" }));
    expect(api.dismissRoutineFix).not.toHaveBeenCalled();
    const ask = within(card.getByRole("group", { name: "Dismiss the suggested fix for greet?" }));
    await user.click(ask.getByRole("button", { name: "Keep" }));
    expect(api.dismissRoutineFix).not.toHaveBeenCalled();

    await user.click(card.getByRole("button", { name: "Dismiss fix" }));
    await user.click(
      within(card.getByRole("group", { name: "Dismiss the suggested fix for greet?" })).getByRole("button", {
        name: "Dismiss",
      }),
    );
    expect(api.dismissRoutineFix).toHaveBeenCalledWith("greet");
    expect(card.queryByRole("button", { name: "Apply fix…" })).toBeNull();
  });
});

describe("lines", () => {
  it("reads consent and runs", () => {
    expect(consentLine(row({ consent: "read_only", changes: [] }))).toBe("Only reads, so it runs on its own.");
    expect(consentLine(row({ consent: "edited" }))).toBe(
      "Edited since you allowed it. Its changes (say: run_terminal_command) won't run until you allow them again.",
    );
    expect(consentLine(row({ consent: null }))).toBeNull();
    const now = 10 * 3_600_000;
    expect(runsLine(row({ runs: 3, modelCalls: 1, lastAtMs: now - 2 * 3_600_000, lastOk: false }), now)).toBe(
      "3 runs, 1 model call. Last 2h ago, stopped.",
    );
    expect(runsOnLine(row({ runsHere: false, ownerDeviceName: "Laptop" }))).toBe("Runs on Laptop");
    expect(runsOnLine(row({ runsHere: false, ownerDeviceName: null }))).toBe("Runs on another device");
    expect(runsOnLine(row())).toBeNull();
  });
});
