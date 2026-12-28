import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { EngineJob, SlicerEngine } from "./api";
import { JOB_POLL_MS, SlicerEngines } from "./SlicerEngines";

vi.mock("../../transport", () => ({ call: vi.fn(), subscribe: vi.fn() }));

const engine = (over: Partial<SlicerEngine> = {}): SlicerEngine => ({
  id: "creality-print",
  name: "Creality Print",
  licence: "AGPL-3.0",
  sourceUrl: "https://github.com/CrealityOfficial/CrealityPrint",
  default: true,
  offeredVersion: "7.3.3",
  canInstall: true,
  origin: null,
  path: null,
  version: null,
  size: null,
  health: null,
  refusal: null,
  update: false,
  customPath: null,
  customMissing: false,
  job: null,
  ...over,
});

const installed = (over: Partial<SlicerEngine> = {}) =>
  engine({
    origin: "managed",
    path: "/home/user/.config/nyx/bin/slicers/crealityprint/7.3.3-1/CrealityPrint.AppImage",
    version: "7.3.3",
    size: 209_715_200,
    health: { ok: true, version: "7.3.3", detail: null },
    ...over,
  });

const prusa = (over: Partial<SlicerEngine> = {}) =>
  engine({
    id: "prusa-slicer",
    name: "PrusaSlicer",
    default: false,
    offeredVersion: "2.9.8",
    sourceUrl: "https://github.com/prusa3d/PrusaSlicer",
    ...over,
  });

/** What each command answers next; the last answer repeats. */
function answer(answers: Record<string, SlicerEngine[][]>) {
  vi.mocked(call).mockImplementation((command: string) => {
    const queue = answers[command];
    if (!queue) return Promise.reject(new Error(`unexpected ${command}`));
    return Promise.resolve(queue.length > 1 ? queue.shift()! : queue[0]);
  });
}

const card = (name: string) => screen.findByRole("region", { name });
const calls = () => vi.mocked(call).mock.calls.map(([command, args]) => (args ? [command, args] : [command]));

describe("SlicerEngines", () => {
  beforeEach(() => {
    vi.mocked(call).mockReset();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("shows each engine's state, version, size, licence and source", async () => {
    answer({ slicer_engines_list: [[installed(), prusa()]] });
    render(<SlicerEngines />);

    const creality = await card("Creality Print");
    for (const text of ["Default", "Installed", "7.3.3", "200.0 MB", "Installed by Nyx Agent"]) {
      expect(within(creality).getByText(text)).toBeInTheDocument();
    }
    expect(within(creality).getByText(/AGPL-3\.0/)).toBeInTheDocument();
    expect(within(creality).getByRole("link", { name: "Source code" })).toHaveAttribute(
      "href",
      "https://github.com/CrealityOfficial/CrealityPrint",
    );
    expect(
      within(creality).queryByRole("button", {
        name: /Install|Update|as default/,
      }),
    ).toBeNull();

    const other = await card("PrusaSlicer");
    expect(within(other).getByText("Not installed")).toBeInTheDocument();
    expect(within(other).getByRole("button", { name: "Install PrusaSlicer" })).toHaveTextContent("Install 2.9.8");
    expect(within(other).queryByRole("button", { name: /Remove/ })).toBeNull();
    expect(calls()).toEqual([["slicer_engines_list"]]);
  });

  it("installs with one click, follows the download and stops asking when it is done", async () => {
    vi.useFakeTimers();
    const job = (over: Partial<Extract<EngineJob, { step: "downloading" }>>): EngineJob => ({
      state: "running",
      canCancel: true,
      step: "downloading",
      done: 0,
      total: null,
      ...over,
    });
    answer({
      slicer_engines_list: [
        [engine()],
        [engine({ job: job({ done: 52_428_800, total: 209_715_200 }) })],
        [
          engine({
            job: { state: "running", canCancel: false, step: "checking" },
          }),
        ],
        [installed()],
      ],
      slicer_engine_install: [
        [
          engine({
            job: { state: "running", canCancel: true, step: "resolving" },
          }),
        ],
      ],
    });
    render(<SlicerEngines />);
    await act(async () => {});
    fireEvent.click(screen.getByRole("button", { name: "Install Creality Print" }));
    await act(async () => {});
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("Looking up the download…")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Install Creality Print" })).toBeNull();

    const tick = () => act(async () => void (await vi.advanceTimersByTimeAsync(JOB_POLL_MS)));
    await tick();
    expect(screen.getByRole("progressbar", { name: "Creality Print download" })).toHaveAttribute("aria-valuenow", "25");
    expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();
    await tick();
    expect(screen.getByText("Starting it once to check it…")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    await tick();
    expect(screen.getByText("Installed")).toBeInTheDocument();

    const before = vi.mocked(call).mock.calls.length;
    await tick();
    await tick();
    expect(vi.mocked(call).mock.calls.length).toBe(before);
  });

  it("changes the default and removes an engine without asking again", async () => {
    answer({
      slicer_engines_list: [[installed(), prusa()]],
      slicer_engine_set_default: [[installed({ default: false }), prusa({ default: true })]],
      slicer_engine_remove: [[engine({ default: false }), prusa({ default: true })]],
    });
    render(<SlicerEngines />);
    await userEvent.click(await screen.findByRole("button", { name: "Use PrusaSlicer as default" }));
    expect(within(await card("PrusaSlicer")).getByText("Default")).toBeInTheDocument();
    expect(within(await card("Creality Print")).queryByText("Default")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Remove Creality Print" }));
    expect(within(await card("Creality Print")).getByText("Not installed")).toBeInTheDocument();
    expect(calls().slice(1)).toEqual([
      ["slicer_engine_set_default", { id: "prusa-slicer" }],
      ["slicer_engine_remove", { id: "creality-print" }],
    ]);
  });

  it("says why an older Creality Print can't be used and offers a newer one", async () => {
    const refusal = "Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 7.3.3 or choose OrcaSlicer under Slicer engines in Settings.";
    // It may have been checked as working by an earlier version of the app.
    const old = installed({
      origin: "found",
      path: "/opt/CrealityPrint",
      version: "7.2.1.5476",
      health: { ok: true, version: "7.2.1.5476", detail: null },
      refusal,
    });
    answer({ slicer_engines_list: [[old]], slicer_engine_install: [[installed()]] });
    render(<SlicerEngines />);
    const c = await card("Creality Print");
    expect(within(c).getByText("Can't use")).toBeInTheDocument();
    expect(within(c).getByText(refusal)).toBeVisible();
    expect(within(c).queryByText("Installed")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();

    const install = within(c).getByRole("button", { name: "Install Creality Print" });
    expect(install).toHaveTextContent("Install 7.3.3");
    await userEvent.click(install);
    expect(await within(c).findByText("Installed")).toBeInTheDocument();
    expect(within(c).queryByText(refusal)).toBeNull();
    expect(calls().at(-1)).toEqual(["slicer_engine_install", { id: "creality-print" }]);
  });

  it("checks a found engine once and says why one didn't start", async () => {
    const found = { origin: "found", path: "/usr/bin/prusa-slicer" } as const;
    const health = {
      ok: false,
      version: null,
      detail: "libGL.so.1 is missing",
    };
    answer({
      slicer_engines_list: [[prusa(found)]],
      slicer_engines_redetect: [[prusa({ ...found, health })]],
    });
    render(<SlicerEngines />);
    const c = await card("PrusaSlicer");
    expect(await within(c).findByText("Didn't start")).toBeInTheDocument();
    expect(within(c).getByText("It said: libGL.so.1 is missing")).toBeInTheDocument();
    expect(within(c).getByRole("button", { name: "Install PrusaSlicer" })).toBeEnabled();
    expect(within(c).queryByRole("button", { name: /Remove/ })).toBeNull();
    expect(calls()).toEqual([["slicer_engines_list"], ["slicer_engines_redetect", { again: false }]]);

    await userEvent.click(screen.getByRole("button", { name: "Re-detect" }));
    expect(calls().at(-1)).toEqual(["slicer_engines_redetect", { again: true }]);
  });

  it("keeps the first check's result when something is clicked while it runs", async () => {
    const found = { origin: "found", path: "/usr/bin/prusa-slicer" } as const;
    const health = { ok: true, version: "2.9.8", detail: null };
    let finish = (_: SlicerEngine[]) => {};
    const lists = [[prusa(found)], [prusa({ ...found, health, version: "2.9.8", default: true })]];
    vi.mocked(call).mockImplementation((command: string) => {
      if (command === "slicer_engines_list") return Promise.resolve(lists.shift()!);
      if (command === "slicer_engine_set_default") return Promise.resolve([prusa({ ...found, default: true })]);
      return new Promise((resolve) => (finish = resolve as typeof finish));
    });
    render(<SlicerEngines />);
    await userEvent.click(await screen.findByRole("button", { name: "Use PrusaSlicer as default" }));
    const c = await card("PrusaSlicer");
    expect(await within(c).findByText("Default")).toBeInTheDocument();
    await act(async () => finish([prusa({ ...found, health })]));
    expect(await within(c).findByText("2.9.8")).toBeInTheDocument();
    expect(within(c).getByText("Default")).toBeInTheDocument();
    expect(calls().map(([command]) => command)).toEqual([
      "slicer_engines_list",
      "slicer_engines_redetect",
      "slicer_engine_set_default",
      "slicer_engines_list",
    ]);
  });

  it("shows the path you chose when an install finishes behind the file window", async () => {
    const job = {
      state: "running",
      step: "unpacking",
      done: null,
      total: null,
    } as unknown as SlicerEngine["job"];
    const mine = prusa({
      origin: "custom",
      path: "/mine/prusa",
      customPath: "/mine/prusa",
      health: { ok: true, version: "2.9.8", detail: null },
    });
    const lists = [[prusa({ job })], [prusa()], [mine]];
    let choose = (_: SlicerEngine[]) => {};
    vi.mocked(call).mockImplementation((command: string) => {
      if (command === "slicer_engines_list") return Promise.resolve(lists.length > 1 ? lists.shift()! : lists[0]);
      return new Promise((resolve) => (choose = resolve as typeof choose));
    });
    render(<SlicerEngines />);
    const c = await card("PrusaSlicer");
    await userEvent.click(within(c).getByText("Use a copy you already have"));
    await userEvent.click(within(c).getByRole("button", { name: /Browse/ }));
    await waitFor(() => expect(lists).toHaveLength(1), { timeout: 3000 });
    await act(async () => choose([mine]));
    expect(await within(c).findByText("The path you chose")).toBeInTheDocument();
  });

  it("can update a Flathub copy, which has no fixed version to compare", async () => {
    const health = { ok: true, version: "2.9.8", detail: null };
    const copy = prusa({
      origin: "managed",
      path: "/x",
      health,
      offeredVersion: null,
    });
    answer({ slicer_engines_list: [[copy]], slicer_engine_install: [[copy]] });
    render(<SlicerEngines />);
    await userEvent.click(await screen.findByRole("button", { name: "Update PrusaSlicer" }));
    expect(calls().at(-1)).toEqual(["slicer_engine_install", { id: "prusa-slicer" }]);
  });

  it("offers an update for its own older copy", async () => {
    answer({
      slicer_engines_list: [[installed({ version: "7.0.1", update: true })]],
      slicer_engine_install: [[installed()]],
    });
    render(<SlicerEngines />);
    const button = await screen.findByRole("button", {
      name: "Update Creality Print",
    });
    expect(button).toHaveTextContent("Update to 7.3.3");
    await userEvent.click(button);
    expect(calls().at(-1)).toEqual(["slicer_engine_install", { id: "creality-print" }]);
  });

  it("saves and clears a custom path, and keeps the text when it is refused", async () => {
    const custom = installed({
      origin: "custom",
      path: "/opt/cp/run",
      customPath: "/opt/cp/run",
    });
    answer({
      slicer_engines_list: [[engine()]],
      slicer_engine_set_path: [[custom], [engine()]],
    });
    render(<SlicerEngines />);
    await userEvent.click(await screen.findByText("Use a copy you already have"));
    const input = screen.getByRole("textbox", {
      name: "Path to Creality Print",
    });
    vi.mocked(call).mockRejectedValueOnce("There is no file at that path.");
    await userEvent.type(input, "/opt/nope");
    await userEvent.click(screen.getByRole("button", { name: "Save path" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("There is no file at that path.");
    expect(input).toHaveValue("/opt/nope");

    await userEvent.clear(input);
    await userEvent.type(input, "/opt/cp/run");
    await userEvent.click(screen.getByRole("button", { name: "Save path" }));
    expect(await screen.findByText("The path you chose")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Clear path" }));
    await waitFor(() => expect(input).toHaveValue(""));
    expect(calls().at(-1)).toEqual(["slicer_engine_set_path", { id: "creality-print", path: "" }]);
  });

  it("shows a failed install with its reason and lets it be tried again", async () => {
    const message = "Creality Print didn't start: libGL.so.1 is missing";
    answer({
      slicer_engines_list: [[engine({ job: { state: "failed", message } })]],
    });
    render(<SlicerEngines />);
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByRole("button", { name: "Install Creality Print" })).toBeEnabled();
  });

  it("offers no install where the makers have no build", async () => {
    answer({ slicer_engines_list: [[engine({ canInstall: false })]] });
    render(<SlicerEngines />);
    expect(await screen.findByText(/no download for this computer/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Install/ })).toBeNull();
  });
});
