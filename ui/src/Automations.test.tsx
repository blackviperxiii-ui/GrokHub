import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { AutomationRow, Blueprint, RunResult, ScheduledRun, SuggestedTile } from "./api";

const ranHandlers = vi.hoisted(() => [] as ((run: ScheduledRun) => void)[]);

const DISK: Blueprint = {
  id: "disk-watch",
  title: "Disk watch",
  body: "Check free space on a path; wake the model only when output changes.",
  seed: "every day at {time} run `df -h {path}` only when it changes and summarize what filled up",
  slots: [
    { key: "path", label: "Path", placeholder: "/" },
    { key: "time", label: "Time", placeholder: "09:00" },
  ],
};

const api = vi.hoisted(() => ({
  listAutomations: vi.fn<() => Promise<AutomationRow[]>>(),
  addAutomation: vi.fn<(text: string) => Promise<AutomationRow[]>>(),
  setAutomationEnabled: vi.fn<(id: string, enabled: boolean) => Promise<AutomationRow[]>>(),
  removeAutomation: vi.fn<(id: string) => Promise<AutomationRow[]>>(),
  runAutomation: vi.fn<(id: string) => Promise<RunResult>>(),
  editAutomation: vi.fn<(id: string, text: string) => Promise<AutomationRow[]>>(),
  listSuggestedAutomations: vi.fn<() => Promise<SuggestedTile[]>>(),
  listAutomationBlueprints: vi.fn<() => Promise<Blueprint[]>>(),
  addSuggestedAutomation: vi.fn<(seed: string) => Promise<AutomationRow[]>>(),
  getAutomationsService: vi.fn<() => Promise<boolean>>(),
  setAutomationsService: vi.fn<(on: boolean) => Promise<boolean>>(),
  fillBlueprintSeed: vi.fn((seed: string, values: Record<string, string>) => {
    let out = seed;
    for (const [key, raw] of Object.entries(values)) {
      const value = raw.trim();
      if (!value) throw new Error(`Fill in ${key} first.`);
      out = out.split(`{${key}}`).join(value);
    }
    if (out.includes("{") && out.includes("}")) throw new Error("Fill in every field first.");
    return out;
  }),
  onAutomationRan: vi.fn((handler: (run: ScheduledRun) => void) => {
    ranHandlers.push(handler);
    return Promise.resolve(() => {
      ranHandlers.splice(ranHandlers.indexOf(handler), 1);
    });
  }),
}));

vi.mock("./api", () => api);

import { editorCloseHandlers, editorDirtyPath, isEditorDirty, resetEditorDirtyForTests } from "./features/unsaved/editorDirty";
import {
  Automations,
  AUTOMATIONS_EMPTY,
  checkLine,
  INSTRUCTIONS_CLAMP_CHARS,
  instructionsLine,
  KEEP_RUNNING,
  lifecycleLine,
  waitLine,
} from "./Automations";

function row(over: Partial<AutomationRow>): AutomationRow {
  return {
    id: "auto-1",
    name: "summarize my inbox",
    instructions: "every weekday at 9am summarize my inbox",
    enabled: true,
    summary: "weekdays at 09:00 · next today 9:00 AM",
    health: null,
    describe: "every weekday at 9am summarize my inbox",
    checkCommand: "",
    gate: { onChange: false, noAgent: false },
    wait: "",
    lifecycle: "",
    lastReply: null,
    ...over,
  };
}

describe("Automations", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockClear();
    for (const fn of [
      api.listAutomations,
      api.addAutomation,
      api.setAutomationEnabled,
      api.removeAutomation,
      api.runAutomation,
      api.editAutomation,
      api.addSuggestedAutomation,
      api.getAutomationsService,
      api.setAutomationsService,
    ])
      fn.mockReset();
    api.listSuggestedAutomations.mockReset().mockResolvedValue([]);
    api.listAutomationBlueprints.mockReset().mockResolvedValue([]);
    api.getAutomationsService.mockRejectedValue("unknown command");
    ranHandlers.length = 0;
  });

  describe("unsaved words", () => {
    beforeEach(() => resetEditorDirtyForTests());

    it("a new automation is marked until it is added", async () => {
      api.listAutomations.mockResolvedValue([]);
      api.addAutomation.mockResolvedValue([row({})]);
      render(<Automations />);
      const box = screen.getByLabelText("New automation");
      await userEvent.type(box, "   ");
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(box, "every day at 9 say hi");
      expect(editorDirtyPath()).toBe("New automation");
      await userEvent.click(screen.getByRole("button", { name: "Add" }));
      expect(isEditorDirty()).toBe(false);
    });

    it("an edit is marked once it differs, and Cancel clears it", async () => {
      api.listAutomations.mockResolvedValue([row({})]);
      render(<Automations />);
      await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
      expect(isEditorDirty()).toBe(false);
      await userEvent.type(screen.getByLabelText("Edit summarize my inbox"), " twice");
      expect(editorDirtyPath()).toBe("Automation summarize my inbox");
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(isEditorDirty()).toBe(false);
    });

    it("the close prompt saves both, says why when one fails, and Discard drops the rest", async () => {
      api.listAutomations.mockResolvedValue([row({})]);
      api.editAutomation.mockResolvedValue([row({})]);
      api.addAutomation.mockRejectedValue(new Error("no schedule in that"));
      render(<Automations />);
      await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
      await userEvent.type(screen.getByLabelText("Edit summarize my inbox"), " twice");
      await userEvent.type(screen.getByLabelText("New automation"), "say hi");
      await act(() => expect(editorCloseHandlers()!.save()).rejects.toThrow("no schedule in that"));
      expect(api.editAutomation).toHaveBeenCalledWith("auto-1", "every weekday at 9am summarize my inbox twice");
      expect(editorDirtyPath()).toBe("New automation");
      act(() => editorCloseHandlers()!.discard());
      expect(isEditorDirty()).toBe(false);
      expect(screen.getByLabelText("New automation")).toHaveValue("");
    });
  });

  it("checkLine names the command and gate", () => {
    expect(checkLine(row({}))).toBeNull();
    expect(
      checkLine(row({ checkCommand: "df -h", gate: { onChange: true, noAgent: false } })),
    ).toBe("checks `df -h` first, only when it changes");
    expect(
      checkLine(row({ checkCommand: "uptime", gate: { onChange: false, noAgent: true } })),
    ).toBe("checks `uptime` first, without AI");
  });

  it("row copy survives a payload that leaves its strings out", () => {
    const partial = row({ checkCommand: undefined, wait: null, lifecycle: undefined } as unknown as Partial<AutomationRow>);
    expect(checkLine(partial)).toBeNull();
    expect(waitLine(partial)).toBeNull();
    expect(lifecycleLine(partial)).toBeNull();
  });

  it("waitLine and lifecycleLine show wait and phases", () => {
    expect(waitLine(row({}))).toBeNull();
    expect(waitLine(row({ wait: "waits until `file:/tmp/ready`" }))).toBe(
      "waits until `file:/tmp/ready`",
    );
    expect(lifecycleLine(row({}))).toBeNull();
    expect(
      lifecycleLine(row({ lifecycle: "run ok · delivery ok · completion ok" })),
    ).toBe("run ok · delivery ok · completion ok");
  });

  it("shows a check line on each gated row", async () => {
    api.listAutomations.mockResolvedValue([
      row({
        checkCommand: "df -h",
        gate: { onChange: true, noAgent: false },
      }),
      row({
        id: "auto-2",
        name: "disk script",
        checkCommand: "df -h /",
        gate: { onChange: false, noAgent: true },
      }),
    ]);
    render(<Automations />);
    const inbox = await screen.findByRole("listitem", { name: "summarize my inbox" });
    expect(inbox).toHaveTextContent("checks `df -h` first, only when it changes");
    expect(screen.getByRole("listitem", { name: "disk script" })).toHaveTextContent(
      "checks `df -h /` first, without AI",
    );
  });

  it("toggles Keep running when the app is closed", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.getAutomationsService.mockResolvedValue(false);
    api.setAutomationsService.mockResolvedValue(true);
    render(<Automations />);
    const switchEl = await screen.findByRole("switch", { name: KEEP_RUNNING });
    expect(switchEl).toHaveAttribute("aria-checked", "false");
    await userEvent.click(switchEl);
    expect(api.setAutomationsService).toHaveBeenCalledWith(true);
    expect(await screen.findByRole("switch", { name: KEEP_RUNNING })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("hides Keep running when the service command is missing", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.getAutomationsService.mockRejectedValue("unknown command");
    render(<Automations />);
    expect(await screen.findByText(AUTOMATIONS_EMPTY)).toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: KEEP_RUNNING })).toBeNull();
  });

  it("renders a Blueprint and saves the filled seed", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.listAutomationBlueprints.mockResolvedValue([DISK]);
    api.addAutomation.mockResolvedValue([
      row({
        id: "auto-disk",
        name: "run `df -h /home/user` only when it changes and summarize what filled up",
        summary: "daily at 08:00 · next today 8:00 AM",
      }),
    ]);
    render(<Automations />);
    const gallery = within(await screen.findByRole("region", { name: "Blueprints" }));
    expect(
      gallery.getByText(
        "Starters with a few fields to fill — script-first checks that fail closed before a model call.",
      ),
    ).toBeInTheDocument();
    const tile = within(gallery.getByRole("listitem", { name: "Disk watch" }));
    await userEvent.click(tile.getByRole("button", { name: "Use" }));
    const path = tile.getByRole("textbox", { name: "Disk watch Path" });
    const time = tile.getByRole("textbox", { name: "Disk watch Time" });
    await userEvent.clear(path);
    await userEvent.type(path, "/home/user");
    await userEvent.clear(time);
    await userEvent.type(time, "08:00");
    await userEvent.click(tile.getByRole("button", { name: "Save" }));
    expect(api.fillBlueprintSeed).toHaveBeenCalledWith(DISK.seed, {
      path: "/home/user",
      time: "08:00",
    });
    expect(api.addAutomation).toHaveBeenCalledWith(
      "every day at 08:00 run `df -h /home/user` only when it changes and summarize what filled up",
    );
    expect(
      await screen.findByRole("listitem", { name: /summarize what filled up/ }),
    ).toBeInTheDocument();
  });

  it.each([
    ["bash", "~/it's here", "~'/it'\\''s here'"],
    ["powershell", "~\\it's here", "($HOME + '\\it''s here')"],
    ["powershell", "D:\\my files", "'D:\\my files'"],
  ] as const)("quotes a Blueprint path for %s: %s", async (pathShell, typed, want) => {
    api.listAutomations.mockResolvedValue([]);
    api.addAutomation.mockResolvedValue([]);
    api.listAutomationBlueprints.mockResolvedValue([
      {
        ...DISK,
        seed: "every day at {time} run `ls '{path}'`",
        slots: [
          { key: "path", label: "Path", placeholder: typed, pathShell },
          { key: "time", label: "Time", placeholder: "09:00" },
        ],
      },
    ]);
    render(<Automations />);
    const tile = within(await screen.findByRole("listitem", { name: "Disk watch" }));
    await userEvent.click(tile.getByRole("button", { name: "Use" }));
    await userEvent.click(tile.getByRole("button", { name: "Save" }));
    expect(api.addAutomation).toHaveBeenCalledWith(`every day at 09:00 run \`ls ${want}\``);
  });

  it("shows no Blueprints section when the catalog cannot load", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.listAutomationBlueprints.mockRejectedValue("unknown command");
    render(<Automations />);
    expect(
      await screen.findByText(
        "No automations yet. Describe one above in plain words and it runs on its own schedule.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Blueprints" })).toBeNull();
  });

  it("adds a Suggested tile and drops it from the list", async () => {
    const midday = { title: "Midday board", body: "Every 12h — summarize the workboard.", seed: "/loop 12h summarize the workboard" };
    const brief = { title: "Morning brief", body: "Every 1d — workboard and last host receipt.", seed: "/loop 1d summarize the workboard and last host receipt" };
    api.listAutomations.mockResolvedValue([]);
    api.listSuggestedAutomations.mockResolvedValueOnce([midday, brief]).mockResolvedValueOnce([brief]);
    api.addSuggestedAutomation.mockResolvedValue([
      row({ id: "auto-2", name: "summarize the workboard", summary: "every 12h · next 8:00 AM" }),
    ]);
    render(<Automations />);
    const suggested = within(await screen.findByRole("region", { name: "Suggested" }));
    expect(suggested.getByText("Suggested from your recent work")).toBeInTheDocument();
    const tile = within(suggested.getByRole("listitem", { name: "Midday board" }));
    expect(tile.getByText("Every 12h — summarize the workboard.")).toBeInTheDocument();
    await userEvent.click(tile.getByRole("button", { name: "Add" }));
    expect(api.addSuggestedAutomation).toHaveBeenCalledWith("/loop 12h summarize the workboard");
    expect(await screen.findByRole("listitem", { name: "summarize the workboard" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "Midday board" })).toBeNull();
    expect(screen.getByRole("listitem", { name: "Morning brief" })).toBeInTheDocument();
    expect(screen.queryByText("No automations yet. Describe one above in plain words and it runs on its own schedule.")).toBeNull();
  });

  it("brings a tile back when its job is removed", async () => {
    const midday = { title: "Midday board", body: "Every 12h — summarize the workboard.", seed: "/loop 12h summarize the workboard" };
    api.listAutomations.mockResolvedValue([row({ id: "auto-2", name: "summarize the workboard" })]);
    api.listSuggestedAutomations.mockResolvedValueOnce([]).mockResolvedValueOnce([midday]);
    api.removeAutomation.mockResolvedValue([]);
    render(<Automations />);
    const job = within(await screen.findByRole("listitem", { name: "summarize the workboard" }));
    expect(screen.queryByRole("region", { name: "Suggested" })).toBeNull();
    await userEvent.click(job.getByRole("button", { name: "Remove…" }));
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(api.removeAutomation).toHaveBeenCalledWith("auto-2");
    expect(await screen.findByRole("listitem", { name: "Midday board" })).toBeInTheDocument();
    expect(api.listSuggestedAutomations).toHaveBeenCalledTimes(2);
  });

  it("shows no Suggested section when there are no tiles or they can't load", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.listSuggestedAutomations.mockRejectedValue("unknown command");
    render(<Automations />);
    expect(await screen.findByText("No automations yet. Describe one above in plain words and it runs on its own schedule.")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Suggested" })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("lists jobs with their schedule and health", async () => {
    api.listAutomations.mockResolvedValue([
      row({}),
      row({
        id: "auto-2",
        name: "board",
        summary: "daily at 07:00 · paused",
        enabled: false,
        health: "Last run failed — API key rejected",
      }),
    ]);
    render(<Automations />);

    const inbox = await screen.findByRole("listitem", { name: "summarize my inbox" });
    expect(inbox).toHaveTextContent("weekdays at 09:00 · next today 9:00 AM");
    expect(within(inbox).getByRole("button", { name: "Pause" })).toBeInTheDocument();
    const board = screen.getByRole("listitem", { name: "board" });
    expect(board).toHaveTextContent("Last run failed — API key rejected");
    expect(within(board).getByRole("button", { name: "Resume" })).toBeInTheDocument();
  });

  it("adds a job from plain text and shows the parser's hint on a miss", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.addAutomation
      .mockRejectedValueOnce('Say when, like "every weekday at 9am summarize my inbox".')
      .mockResolvedValueOnce([row({})]);
    render(<Automations />);
    expect(await screen.findByText("No automations yet. Describe one above in plain words and it runs on its own schedule.")).toBeInTheDocument();

    await userEvent.type(screen.getByLabelText("New automation"), "summarize my inbox{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("Say when");
    expect(screen.getByLabelText("New automation")).toHaveValue("summarize my inbox");

    await userEvent.clear(screen.getByLabelText("New automation"));
    await userEvent.type(
      screen.getByLabelText("New automation"),
      " every weekday at 9am summarize my inbox {Enter}",
    );
    expect(api.addAutomation).toHaveBeenLastCalledWith("every weekday at 9am summarize my inbox");
    expect(await screen.findByRole("listitem", { name: "summarize my inbox" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByLabelText("New automation")).toHaveValue("");
  });

  it("pause and remove send the row's id", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    api.setAutomationEnabled.mockResolvedValue([row({ enabled: false, summary: "paused" })]);
    api.removeAutomation.mockResolvedValue([]);
    render(<Automations />);

    await userEvent.click(await screen.findByRole("button", { name: "Pause" }));
    expect(api.setAutomationEnabled).toHaveBeenCalledWith("auto-1", false);
    expect(await screen.findByRole("button", { name: "Resume" })).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Remove…" }));
    expect(api.removeAutomation).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(api.removeAutomation).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Remove…" }));
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(api.removeAutomation).toHaveBeenCalledWith("auto-1");
    expect(await screen.findByText("No automations yet. Describe one above in plain words and it runs on its own schedule.")).toBeInTheDocument();
  });

  it("Run now shows the reply and keeps Running… while the tab is hidden", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    let finish: (r: RunResult) => void = () => {};
    api.runAutomation.mockImplementation(() => new Promise((resolve) => (finish = resolve)));
    const view = render(<Automations />);

    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    expect(api.runAutomation).toHaveBeenCalledWith("auto-1");
    expect(screen.getByRole("button", { name: "Running…" })).toBeDisabled();
    view.rerender(<Automations active={false} />);
    view.rerender(<Automations active />);
    expect(screen.getByRole("button", { name: "Running…" })).toBeDisabled();

    api.listAutomations.mockResolvedValue([row({ summary: "weekdays at 09:00 · 1 run" })]);
    finish({ text: "3 new mails.", error: "", stop: "end_turn" });

    expect(await screen.findByText("3 new mails.")).toBeInTheDocument();
    expect(await screen.findByText("weekdays at 09:00 · 1 run")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Run now" })).toBeEnabled();
  });

  it("reloads the list each time the tab is shown, not while hidden", async () => {
    api.listAutomations.mockResolvedValueOnce([]).mockResolvedValueOnce([row({})]);
    const view = render(<Automations active />);
    expect(await screen.findByText("No automations yet. Describe one above in plain words and it runs on its own schedule.")).toBeInTheDocument();
    view.rerender(<Automations active={false} />);
    expect(api.listAutomations).toHaveBeenCalledTimes(1);
    view.rerender(<Automations active />);
    expect(await screen.findByRole("listitem", { name: "summarize my inbox" })).toBeInTheDocument();
    expect(api.listAutomations).toHaveBeenCalledTimes(2);
  });

  it("a failed run shows its error", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    api.runAutomation.mockResolvedValue({
      text: "",
      error: "Add an xAI API key in Settings first.",
      stop: "error",
    });
    render(<Automations />);
    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    expect(await screen.findByText("Add an xAI API key in Settings first.")).toBeInTheDocument();
  });

  it("tells chat when a run finishes or fails", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    api.runAutomation
      .mockResolvedValueOnce({ text: "3 new mails, none urgent.", error: "", stop: "end_turn" })
      .mockRejectedValueOnce("The chat worker stopped.");
    const onFinished = vi.fn();
    const onStarted = vi.fn();
    render(<Automations onStarted={onStarted} onFinished={onFinished} />);
    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    await screen.findByText("3 new mails, none urgent.");
    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    await screen.findByText("The chat worker stopped.");
    expect(onFinished.mock.calls).toEqual([
      [{ id: "auto-1", name: "summarize my inbox", ok: true, text: "3 new mails, none urgent." }],
      [{ id: "auto-1", name: "summarize my inbox", ok: false, text: "The chat worker stopped." }],
    ]);
    expect(onStarted.mock.calls).toEqual([
      ["auto-1", "summarize my inbox"],
      ["auto-1", "summarize my inbox"],
    ]);
  });
});

describe("Automations errors and busy guards", () => {
  beforeEach(() => {
    for (const fn of [
      api.listAutomations,
      api.runAutomation,
      api.editAutomation,
      api.setAutomationEnabled,
      api.removeAutomation,
    ])
      fn.mockReset();
    api.listSuggestedAutomations.mockReset().mockResolvedValue([]);
    api.listAutomationBlueprints.mockReset().mockResolvedValue([]);
    api.getAutomationsService.mockReset().mockRejectedValue("unknown command");
    ranHandlers.length = 0;
  });

  it("keeps a finished run's reply and tells chat once when the list refresh fails", async () => {
    api.listAutomations
      .mockResolvedValueOnce([row({})])
      .mockRejectedValueOnce(new Error("automations.json is locked"));
    api.runAutomation.mockResolvedValue({ text: "3 new mails.", error: "", stop: "end_turn" });
    const onFinished = vi.fn();
    render(<Automations onFinished={onFinished} />);
    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("automations.json is locked");
    expect(screen.getByText("3 new mails.")).toBeInTheDocument();
    expect(onFinished.mock.calls).toEqual([
      [{ id: "auto-1", name: "summarize my inbox", ok: true, text: "3 new mails." }],
    ]);
    expect(screen.getByRole("button", { name: "Run now" })).toBeEnabled();
  });

  it("shows a thrown error as a plain sentence, not Error: or [object Object]", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    api.runAutomation.mockRejectedValue(new Error("The chat worker stopped."));
    api.setAutomationEnabled.mockRejectedValue({ code: 7 });
    render(<Automations />);
    await userEvent.click(await screen.findByRole("button", { name: "Run now" }));
    const card = within(screen.getByRole("listitem", { name: "summarize my inbox" }));
    expect(await card.findByText("The chat worker stopped.")).toBeInTheDocument();
    expect(screen.queryByText(/Error: The chat worker stopped/)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Pause" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Something went wrong. Please try again.");
  });

  it("disables Pause, Edit and Remove while one of them is in flight", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    let finish: (rows: AutomationRow[]) => void = () => {};
    api.setAutomationEnabled.mockImplementation(
      () => new Promise<AutomationRow[]>((resolve) => (finish = resolve)),
    );
    render(<Automations />);
    await userEvent.click(await screen.findByRole("button", { name: "Pause" }));
    expect(screen.getByRole("button", { name: "Pause" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Edit" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove…" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Pause" }));
    expect(api.setAutomationEnabled).toHaveBeenCalledTimes(1);
    await act(async () => finish([row({ enabled: false })]));
    expect(await screen.findByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Remove…" })).toBeEnabled();
  });

  it("does not save blank words and saves once while a save is in flight", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    let finish: (rows: AutomationRow[]) => void = () => {};
    api.editAutomation.mockImplementation(
      () => new Promise<AutomationRow[]>((resolve) => (finish = resolve)),
    );
    render(<Automations />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const box = screen.getByRole("textbox", { name: "Edit summarize my inbox" });
    await userEvent.clear(box);
    await userEvent.type(box, "   ");
    fireEvent.submit(box.closest("form") as HTMLFormElement);
    expect(api.editAutomation).not.toHaveBeenCalled();

    await userEvent.clear(box);
    await userEvent.type(box, "every day at 8am summarize my inbox");
    fireEvent.submit(box.closest("form") as HTMLFormElement);
    fireEvent.submit(box.closest("form") as HTMLFormElement);
    expect(api.editAutomation).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();
    await act(async () => finish([row({ summary: "daily at 08:00" })]));
    expect(await screen.findByText("daily at 08:00")).toBeInTheDocument();
  });
});

describe("Automations instructions and last reply", () => {
  beforeEach(() => {
    for (const fn of [api.listAutomations, api.runAutomation]) fn.mockReset();
    api.listSuggestedAutomations.mockReset().mockResolvedValue([]);
    api.listAutomationBlueprints.mockReset().mockResolvedValue([]);
    api.getAutomationsService.mockReset().mockRejectedValue("unknown command");
    ranHandlers.length = 0;
  });

  it("instructionsLine skips empty words and words that repeat the name", () => {
    expect(instructionsLine(row({ instructions: "  " }))).toBeNull();
    expect(instructionsLine(row({ name: "Check disk", instructions: "check disk" }))).toBeNull();
    expect(instructionsLine(row({}))).toBe("every weekday at 9am summarize my inbox");
  });

  it("shows each card's instructions, even with Edit hidden, and clamps long ones", async () => {
    const long = `${"Read every unread mail in the work inbox and list who wrote, ".repeat(3)}then draft replies.`;
    expect(long.length).toBeGreaterThan(INSTRUCTIONS_CLAMP_CHARS);
    api.listAutomations.mockResolvedValue([
      row({ describe: null }),
      row({ id: "auto-2", name: "long one", instructions: long }),
    ]);
    render(<Automations />);
    const short = within(await screen.findByRole("listitem", { name: "summarize my inbox" }));
    expect(short.getByText("every weekday at 9am summarize my inbox")).toBeInTheDocument();
    expect(short.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(short.queryByRole("button", { name: "Show more" })).toBeNull();

    const card = within(screen.getByRole("listitem", { name: "long one" }));
    const text = card.getByText(long);
    expect(text).toHaveClass("auto-instructions-text--clamped");
    const more = card.getByRole("button", { name: "Show more" });
    expect(more).toHaveAttribute("aria-expanded", "false");
    expect(more).toHaveAttribute("aria-controls", text.id);
    await userEvent.click(more);
    expect(text).not.toHaveClass("auto-instructions-text--clamped");
    const less = card.getByRole("button", { name: "Show less" });
    expect(less).toHaveAttribute("aria-expanded", "true");
    await userEvent.click(less);
    expect(text).toHaveClass("auto-instructions-text--clamped");
  });

  it("shows a newer saved reply after returning to the tab, not this page's older one", async () => {
    api.listAutomations.mockResolvedValue([row({ lastReply: "Inbox: 2 new mails." })]);
    api.runAutomation.mockResolvedValue({ text: "Inbox: 5 new mails.", error: "", stop: "end_turn" });
    const view = render(<Automations />);
    const card = within(await screen.findByRole("listitem", { name: "summarize my inbox" }));
    await userEvent.click(card.getByRole("button", { name: "Run now" }));
    expect(await card.findByRole("group", { name: "Run reply" })).toHaveTextContent("Inbox: 5 new mails.");

    view.rerender(<Automations active={false} />);
    api.listAutomations.mockResolvedValue([row({ lastReply: "Inbox is unreachable." })]);
    view.rerender(<Automations active />);
    const kept = await screen.findByRole("group", { name: "Last run" });
    expect(kept).toHaveTextContent("Inbox is unreachable.");
    expect(screen.queryByText("Inbox: 5 new mails.")).toBeNull();
  });

  it("shows the kept reply as Last run, and this visit's run reply over it", async () => {
    api.listAutomations.mockResolvedValue([
      row({ lastReply: "Inbox: 2 new mails." }),
      row({ id: "auto-2", name: "never ran" }),
    ]);
    api.runAutomation.mockResolvedValue({ text: "Inbox: 5 new mails.", error: "", stop: "end_turn" });
    render(<Automations />);
    const card = within(await screen.findByRole("listitem", { name: "summarize my inbox" }));
    const kept = card.getByRole("group", { name: "Last run" });
    expect(kept).toHaveTextContent("Last run");
    expect(kept).toHaveTextContent("Inbox: 2 new mails.");
    const never = within(screen.getByRole("listitem", { name: "never ran" }));
    expect(never.queryByRole("group", { name: "Last run" })).toBeNull();
    expect(never.queryByRole("group", { name: "Run reply" })).toBeNull();

    await userEvent.click(card.getAllByRole("button", { name: "Run now" })[0]);
    const fresh = await card.findByRole("group", { name: "Run reply" });
    expect(fresh).toHaveTextContent("Inbox: 5 new mails.");
    expect(card.queryByText("Inbox: 2 new mails.")).toBeNull();
    expect(card.queryByText("Last run")).toBeNull();
  });
});

describe("Automations edit and schedule", () => {
  beforeEach(() => {
    for (const fn of [api.listAutomations, api.editAutomation]) fn.mockReset();
    api.listSuggestedAutomations.mockReset().mockResolvedValue([]);
    api.listAutomationBlueprints.mockReset().mockResolvedValue([]);
    api.getAutomationsService.mockReset().mockRejectedValue("unknown command");
    ranHandlers.length = 0;
  });

  it("Edit opens the row's words, saves the new ones, and keeps the box on a miss", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    api.editAutomation
      .mockRejectedValueOnce('Say when, like "every weekday at 9am summarize my inbox".')
      .mockResolvedValueOnce([
        row({
          name: "summarize my mail",
          instructions: "every day at 7am summarize my mail",
          summary: "daily at 07:00 · next Wed 7:00 AM",
          describe: "every day at 7am summarize my mail",
        }),
      ]);
    render(<Automations />);

    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const box = screen.getByLabelText("Edit summarize my inbox");
    expect(box).toHaveValue("every weekday at 9am summarize my inbox");
    expect(screen.getByRole("button", { name: "Edit" })).toBeDisabled();

    await userEvent.clear(box);
    await userEvent.type(box, "summarize my mail{Enter}");
    expect(api.editAutomation).toHaveBeenLastCalledWith("auto-1", "summarize my mail");
    expect(await screen.findByRole("alert")).toHaveTextContent("Say when");
    expect(screen.getByLabelText("Edit summarize my inbox")).toHaveValue("summarize my mail");

    await userEvent.clear(box);
    await userEvent.type(box, " every day at 7am summarize my mail {Enter}");
    expect(api.editAutomation).toHaveBeenLastCalledWith("auto-1", "every day at 7am summarize my mail");
    const edited = await screen.findByRole("listitem", { name: "summarize my mail" });
    expect(edited).toHaveTextContent("daily at 07:00 · next Wed 7:00 AM");
    expect(screen.queryByRole("textbox", { name: /^Edit / })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("Cancel closes the box without saving", async () => {
    api.listAutomations.mockResolvedValue([row({})]);
    render(<Automations />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByLabelText("Edit summarize my inbox")).toBeNull();
    expect(api.editAutomation).not.toHaveBeenCalled();
  });

  it("hides Edit when words can't say the schedule", async () => {
    api.listAutomations.mockResolvedValue([
      row({ id: "auto-weekly", name: "weekly review", describe: null, summary: "weekly at 09:00" }),
      row({}),
    ]);
    render(<Automations />);
    const weekly = await screen.findByRole("listitem", { name: "weekly review" });
    expect(within(weekly).queryByRole("button", { name: "Edit" })).toBeNull();
    expect(screen.queryByText("Runs in the cabin")).toBeNull();
    expect(screen.getByText(/Nyx Agent runs these on schedule while it is open or in the tray\./)).toBeInTheDocument();
  });

  it("a scheduled run shows its reply and reloads the row while the tab shows", async () => {
    api.listAutomations
      .mockResolvedValueOnce([row({})])
      .mockResolvedValueOnce([row({ summary: "weekdays at 09:00 · next Wed 9:00 AM · 1 run" })]);
    render(<Automations />);
    await screen.findByRole("listitem", { name: "summarize my inbox" });
    await waitForHandler();
    act(() => {
      ranHandlers[0]({
        id: "auto-1",
        name: "summarize my inbox",
        result: { text: "3 new mails.", error: "", stop: "end_turn" },
      });
    });
    expect(await screen.findByText("3 new mails.")).toBeInTheDocument();
    expect(await screen.findByText("weekdays at 09:00 · next Wed 9:00 AM · 1 run")).toBeInTheDocument();
    expect(api.listAutomations).toHaveBeenCalledTimes(2);
  });

  it("swallows onAutomationRan listener registration rejection", async () => {
    api.listAutomations.mockResolvedValue([]);
    api.onAutomationRan.mockRejectedValueOnce(new Error("events unavailable"));
    render(<Automations />);
    expect(await screen.findByText(AUTOMATIONS_EMPTY)).toBeInTheDocument();
  });

  it("shows status pills and cancels edit and blueprint forms on Escape", async () => {
    api.listAutomations.mockResolvedValue([
      row({ id: "a1", name: "morning digest", enabled: true }),
      row({ id: "a2", name: "paused check", enabled: false }),
    ]);
    api.listAutomationBlueprints.mockResolvedValue([DISK]);
    render(<Automations />);

    const activeCard = await screen.findByRole("listitem", { name: "morning digest" });
    const pausedCard = screen.getByRole("listitem", { name: "paused check" });
    expect(within(activeCard).getByText("Active")).toBeInTheDocument();
    expect(within(pausedCard).getByText("Paused")).toBeInTheDocument();
    expect(pausedCard).toHaveClass("auto-card--paused");

    await userEvent.click(within(activeCard).getByRole("button", { name: "Edit" }));
    const editBox = screen.getByLabelText("Edit morning digest");
    editBox.focus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByLabelText("Edit morning digest")).toBeNull();

    const bpCard = screen.getByRole("listitem", { name: "Disk watch" });
    await userEvent.click(within(bpCard).getByRole("button", { name: "Use" }));
    const pathInput = within(bpCard).getByLabelText("Disk watch Path");
    pathInput.focus();
    await userEvent.keyboard("{Escape}");
    expect(within(bpCard).queryByLabelText("Disk watch Path")).toBeNull();
  });

  it("offers Try again when initial load fails and recovers on retry", async () => {
    api.listAutomations
      .mockRejectedValueOnce("automations.json is unreadable")
      .mockResolvedValueOnce([row({ id: "a-ok", name: "Morning brief" })]);
    render(<Automations />);
    expect(await screen.findByRole("alert")).toHaveTextContent("automations.json is unreadable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("listitem", { name: "Morning brief" })).toBeInTheDocument();
  });

  it("disables Add while an automation is being created to prevent duplicates", async () => {
    let resolveAdd: (rows: AutomationRow[]) => void = () => {};
    api.listAutomations.mockResolvedValue([]);
    api.addAutomation.mockImplementation(
      () => new Promise<AutomationRow[]>((resolve) => (resolveAdd = resolve)),
    );
    render(<Automations />);
    const input = await screen.findByLabelText("New automation");
    await userEvent.type(input, "every day at 8am check disk");
    await userEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("button", { name: "Adding…" })).toBeDisabled();
    expect(api.addAutomation).toHaveBeenCalledTimes(1);
    resolveAdd([row({ id: "a-disk", name: "Disk check" })]);
    expect(await screen.findByRole("listitem", { name: "Disk check" })).toBeInTheDocument();
  });
});

async function waitForHandler() {
  for (let i = 0; i < 20 && ranHandlers.length === 0; i++) await Promise.resolve();
  expect(ranHandlers.length).toBe(1);
}

describe("wallClock", () => {
  it("reads the local weekday, hour and minute", async () => {
    const real = await vi.importActual<typeof import("./api")>("./api");
    expect(real.wallClock(new Date(2026, 9, 27, 8, 5))).toEqual({
      weekday: 2,
      hour: 8,
      minute: 5,
    });
  });
});
