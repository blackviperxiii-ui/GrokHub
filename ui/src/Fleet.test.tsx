import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FleetMachine, FleetRow, FleetUsage } from "./api";

const api = vi.hoisted(() => ({
  fleetMachines: vi.fn<() => Promise<FleetMachine[]>>(),
  fleetUsage: vi.fn<() => Promise<FleetUsage>>(),
  getFleetRows: vi.fn<() => Promise<FleetRow[]>>(),
  setFleetRow: vi.fn<(row: FleetRow) => Promise<FleetRow[]>>(),
}));

vi.mock("./api", () => api);

const blender = vi.hoisted(() => ({
  fetchBlenderStatus: vi.fn(),
}));

vi.mock("./features/fleet/blenderTools", () => blender);

import { Fleet, GROK_RESET, machineLine, NO_CLAUDE, NO_GROK, NO_OTHERS, PCT_ONLY, pctValue, resetsIn, ROLLING_NOTE, seenLine, tokens, tokensLine, usedOf } from "./Fleet";

const MINUTE = 60_000;
const NOW = Date.now();
const DESK: FleetMachine = {
  id: "this",
  name: "desk-1",
  cpuPct: 23,
  ramMb: 16384,
  freeRamMb: 7168,
  appVersion: "3.6.0",
  atMs: NOW,
  online: true,
  thisComputer: true,
};
const LAPTOP: FleetMachine = {
  id: "p1",
  name: "laptop-2",
  cpuPct: null,
  ramMb: 8192,
  freeRamMb: 2048,
  appVersion: "3.5.0",
  atMs: NOW - 20 * MINUTE,
  online: false,
  thisComputer: false,
};
const TOKENS = { input: 1_200, output: 340_000, cacheWrite: 100_000, cacheRead: 2_000_000 };
const USAGE: FleetUsage = {
  claude: {
    window: TOKENS,
    windowResetsAtMs: NOW + 27 * MINUTE,
    windowRolling: false,
    week: { input: 100_000, output: 1_500_000, cacheWrite: 0, cacheRead: 9_000_000 },
    lastAtMs: NOW - 2 * MINUTE,
  },
  grok: { requestsLeft: 10, requestsLimit: 100, tokensLeft: null, tokensLimit: null, resetsAtMs: NOW + 90 * MINUTE, seenMs: NOW },
};
const EMPTY_ROWS: FleetRow[] = [
  { id: "cursor", windowPct: null, windowResetsAtMs: null, periodPct: null, periodResetsAtMs: null, updatedAt: 0 },
  { id: "antigravity", windowPct: null, windowResetsAtMs: null, periodPct: null, periodResetsAtMs: null, updatedAt: 0 },
];
const ACTIVE_ROWS: FleetRow[] = [
  { id: "cursor", windowPct: 20, windowResetsAtMs: null, periodPct: null, periodResetsAtMs: null, updatedAt: NOW - MINUTE },
  { id: "antigravity", windowPct: 10, windowResetsAtMs: null, periodPct: null, periodResetsAtMs: null, updatedAt: NOW - MINUTE },
];

beforeEach(() => {
  vi.clearAllMocks();
  api.fleetMachines.mockResolvedValue([DESK, LAPTOP]);
  api.fleetUsage.mockResolvedValue(USAGE);
  api.getFleetRows.mockResolvedValue(ACTIVE_ROWS);
  blender.fetchBlenderStatus.mockResolvedValue({
    kind: "missing",
    note: "Blender is not installed on this computer.",
  });
});

describe("Fleet lines", () => {
  it("shortens token counts", () => {
    expect(tokens(950)).toBe("950");
    expect(tokens(340_000)).toBe("340k");
    expect(tokens(999_499)).toBe("999k");
    expect(tokens(999_600)).toBe("1.0M");
    expect(tokens(2_101_200)).toBe("2.1M");
    expect(tokensLine(TOKENS)).toBe("2.1M in · 340k out");
  });

  it("says when a limit resets", () => {
    expect(resetsIn(NOW + 27 * MINUTE, NOW)).toBe("resets in 27 min");
    expect(resetsIn(NOW + 70 * MINUTE, NOW)).toBe("resets in 1 h 10 min");
    expect(resetsIn(NOW + 120 * MINUTE, NOW)).toBe("resets in 2 h");
    expect(resetsIn(NOW + 3 * 24 * 60 * MINUTE, NOW)).toBe("resets in 3 days");
    expect(resetsIn(NOW - MINUTE, NOW)).toBe("reset");
  });

  it("describes a machine and when it was seen", () => {
    expect(machineLine(DESK)).toBe("CPU 23% · 9.0 of 16 GB used · 3.6.0");
    expect(machineLine(LAPTOP)).toBe("CPU – · 6.0 of 8.0 GB used · 3.5.0");
    expect(machineLine({ ...LAPTOP, ramMb: null, freeRamMb: null })).toBe("CPU – · Memory – · 3.5.0");
    expect(machineLine({ ...LAPTOP, freeRamMb: 9000 })).toBe("CPU – · 0.0 of 8.0 GB used · 3.5.0");
    expect(seenLine(DESK, NOW)).toBe("This computer");
    expect(seenLine(LAPTOP, NOW)).toBe("Asleep · last seen 20 min ago");
    expect(seenLine({ ...LAPTOP, online: true, atMs: NOW - MINUTE }, NOW)).toBe("Online · 1 min ago");
  });

  it("reads a percent field: empty clears, over 100 caps, anything else is refused", () => {
    expect(pctValue("")).toBeNull();
    expect(pctValue(" 40% ")).toBe(40);
    expect(pctValue("140")).toBe(100);
    expect(pctValue("forty")).toBeUndefined();
    expect(pctValue("4o")).toBeUndefined();
    expect(pctValue("-5")).toBeUndefined();
  });

  it("works out the part of a limit used", () => {
    expect(usedOf(10, 100)).toBe(0.9);
    expect(usedOf(null, 100)).toBeNull();
    expect(usedOf(5, 0)).toBeNull();
    expect(usedOf(200, 100)).toBe(0);
  });
});

describe("Fleet page", () => {
  it("shows every machine, an asleep one dimmed, and each plan", async () => {
    render(<Fleet />);
    const machines = await screen.findByRole("list", { name: "Machines" });
    const rows = within(machines).getAllByRole("listitem");
    expect(rows.map((row) => row.querySelector(".card-title")?.textContent)).toEqual(["desk-1", "laptop-2"]);
    expect(rows[0]).not.toHaveClass("fleet-machine--asleep");
    expect(rows[1]).toHaveClass("fleet-machine--asleep");
    expect(screen.queryByText(NO_OTHERS)).not.toBeInTheDocument();

    const claude = await screen.findByLabelText("Claude");
    expect(claude).toHaveTextContent("5-hour window: 2.1M in · 340k out, resets in 27 min");
    expect(claude).toHaveTextContent("Last 7 days: 9.1M in · 1.5M out");
    expect(claude).toHaveTextContent("Last used 2 min ago");

    const grok = screen.getByLabelText("Grok");
    expect(grok).toHaveTextContent("resets in 1 h 30 min");
    expect(grok).toHaveTextContent("Server-reported limit (informational only — never blocks)");
    expect(grok).toHaveTextContent("Requests: 10 of 100 left");
    const bar = within(grok).getByRole("progressbar", { name: "Grok requests used" });
    expect(bar).toHaveAttribute("aria-valuenow", "90");
    expect(bar).toHaveClass("glow-bar--hot", "fleet-bar");
    expect(grok.querySelector(".usage-ring--hot .usage-ring-pct")).toHaveTextContent("90%");

    expect(screen.getByLabelText("Cursor")).toHaveTextContent("You filled this in 1 min ago.");
    expect(screen.getByLabelText("Antigravity")).toHaveTextContent("You filled this in 1 min ago.");
  });

  it("shows detected Blender version and bridge status on Fleet", async () => {
    blender.fetchBlenderStatus.mockResolvedValue({
      kind: "found",
      version: "4.2.3",
      supported: true,
      bridge: "idle",
      cleaveInstalled: false,
    });
    render(<Fleet />);
    expect(await screen.findByLabelText("Blender")).toHaveTextContent("Blender 4.2.3. Bridge idle.");
    expect(screen.getByRole("heading", { name: "Detected tools" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();
  });

  it("hides Coding plans cards until the matching tool is detected", async () => {
    api.fleetMachines.mockResolvedValue([DESK]);
    api.fleetUsage.mockResolvedValue({ claude: null, grok: null });
    api.getFleetRows.mockResolvedValue(EMPTY_ROWS);
    const first = render(<Fleet />);
    expect(await screen.findByText(NO_OTHERS)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Track another plan" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Coding plans" })).toBeInTheDocument();
    expect(screen.queryByText(NO_CLAUDE)).not.toBeInTheDocument();
    expect(screen.queryByText(NO_GROK)).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Claude")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Grok")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Cursor")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Antigravity")).not.toBeInTheDocument();
    first.unmount();

    // Only Claude detected -> shows 1 plan and keeps Grok/Cursor/Antigravity hidden.
    api.fleetUsage.mockResolvedValue({ claude: USAGE.claude, grok: null });
    render(<Fleet />);
    expect(await screen.findByLabelText("Claude")).toBeInTheDocument();
    expect(screen.getByText("1 plan")).toBeInTheDocument();
    expect(screen.queryByLabelText("Grok")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Cursor")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Antigravity")).not.toBeInTheDocument();
  });

  it("marks a rolling Claude window", async () => {
    api.fleetUsage.mockResolvedValue({ ...USAGE, claude: { ...USAGE.claude!, windowRolling: true, windowResetsAtMs: null } });
    render(<Fleet />);
    const claude = await screen.findByLabelText("Claude");
    expect(claude).toHaveTextContent(ROLLING_NOTE);
    expect(claude).not.toHaveTextContent("resets in");
  });

  it("saves a Cursor row the user fills in, clamped to 100", async () => {
    const saved: FleetRow = { id: "cursor", windowPct: 20, windowResetsAtMs: null, periodPct: 100, periodResetsAtMs: null, updatedAt: NOW };
    api.setFleetRow.mockResolvedValue([saved, ACTIVE_ROWS[1]]);
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    await userEvent.type(within(cursor).getByLabelText("This period % used"), "140");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));
    expect(api.setFleetRow).toHaveBeenCalledWith({
      id: "cursor",
      windowPct: 20,
      windowResetsAtMs: null,
      periodPct: 100,
      periodResetsAtMs: null,
      updatedAt: ACTIVE_ROWS[0].updatedAt,
    });
    expect(await within(cursor).findByText("You filled this in just now.")).toBeInTheDocument();
    expect(within(cursor).getByRole("progressbar", { name: "Cursor period used" })).toHaveAttribute("aria-valuenow", "100");
    expect(within(cursor).getByRole("button", { name: "Update" })).toBeInTheDocument();
  });

  it("keeps the form and what was typed when a save fails or a percent isn't a number", async () => {
    const saved: FleetRow = { ...EMPTY_ROWS[0], windowPct: 40, updatedAt: NOW - 5 * MINUTE };
    api.getFleetRows.mockResolvedValue([saved, EMPTY_ROWS[1]]);
    api.setFleetRow.mockRejectedValue("No space left on device");
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const field = within(cursor).getByLabelText("Short window % used");
    await userEvent.clear(field);
    await userEvent.type(field, "forty");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));
    expect(within(cursor).getByText(PCT_ONLY)).toBeInTheDocument();
    expect(api.setFleetRow).not.toHaveBeenCalled();

    await userEvent.clear(field);
    await userEvent.type(field, "77");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("status")).toHaveTextContent("No space left on device");
    expect(api.setFleetRow).toHaveBeenCalledTimes(1);
    expect(within(cursor).getByLabelText("Short window % used")).toHaveValue("77");
    expect(within(cursor).queryByText(PCT_ONLY)).not.toBeInTheDocument();
  });

  it("refreshes on Refresh and shows a failure without dropping what it had", async () => {
    render(<Fleet />);
    await screen.findByLabelText("Claude");
    expect(api.fleetMachines).toHaveBeenCalledTimes(1);
    api.fleetMachines.mockRejectedValue("The hub isn't running.");
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByRole("status")).toHaveTextContent("The hub isn't running.");
    expect(api.fleetMachines).toHaveBeenCalledTimes(2);
    expect(api.fleetUsage).toHaveBeenCalledTimes(2);
    expect(screen.getByText("laptop-2")).toBeInTheDocument();
  });

  it("reads nothing while hidden", () => {
    render(<Fleet shown={false} />);
    expect(api.fleetMachines).not.toHaveBeenCalled();
    expect(api.fleetUsage).not.toHaveBeenCalled();
  });

  it("stops showing Checking when initial load fails and ignores stale usage polls after save", async () => {
    api.fleetMachines.mockRejectedValueOnce("machines offline");
    api.fleetUsage.mockRejectedValueOnce("usage offline");
    api.getFleetRows.mockResolvedValueOnce(EMPTY_ROWS);
    const first = render(<Fleet />);
    expect(await screen.findByText("Couldn’t load machines.")).toBeInTheDocument();
    expect(screen.queryByText("Checking…")).not.toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Coding plans" })).toBeInTheDocument();
    expect(screen.getByText("Couldn’t load coding plan usage.")).toBeInTheDocument();
    first.unmount();

    api.fleetMachines.mockResolvedValue([DESK]);
    api.fleetUsage.mockResolvedValueOnce(USAGE);
    api.getFleetRows.mockResolvedValue(ACTIVE_ROWS);
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");

    let resolveSlowPoll!: (u: FleetUsage) => void;
    api.fleetUsage.mockReturnValueOnce(new Promise<FleetUsage>((r) => { resolveSlowPoll = r; }));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));

    const saved: FleetRow = { id: "cursor", windowPct: 55, windowResetsAtMs: null, periodPct: null, periodResetsAtMs: null, updatedAt: NOW };
    api.setFleetRow.mockResolvedValueOnce([saved, ACTIVE_ROWS[1]]);
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const field = within(cursor).getByLabelText("Short window % used");
    await userEvent.clear(field);
    await userEvent.type(field, "55");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));
    expect(await within(cursor).findByText("Short window: 55% used")).toBeInTheDocument();

    resolveSlowPoll(USAGE);
    await Promise.resolve();
    await Promise.resolve();
    expect(within(screen.getByLabelText("Cursor")).getByText("Short window: 55% used")).toBeInTheDocument();
  });

  it("arranges coding plans in a grid and cancels manual editing on Escape", async () => {
    const { container } = render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    expect(container.querySelector(".fleet-plans")).toContainElement(screen.getByLabelText("Claude"));
    expect(container.querySelector(".fleet-plans")).toContainElement(screen.getByLabelText("Grok"));
    expect(container.querySelector(".fleet-plans")).toContainElement(cursor);

    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const shortInput = within(cursor).getByLabelText("Short window % used");
    shortInput.focus();
    await userEvent.keyboard("{Escape}");
    expect(within(cursor).queryByLabelText("Short window % used")).not.toBeInTheDocument();
    expect(within(cursor).getByRole("button", { name: "Update" })).toBeInTheDocument();
  });

  it("keeps the manual cards when usage can't be read", async () => {
    api.fleetUsage.mockRejectedValue("Couldn't read Claude's folder.");
    render(<Fleet />);
    expect(await screen.findByRole("status")).toHaveTextContent("Couldn't read Claude's folder.");
    expect(screen.queryByLabelText("Claude")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Cursor")).toHaveTextContent("You filled this in 1 min ago.");
    expect(screen.getByLabelText("Antigravity")).toHaveTextContent("You filled this in 1 min ago.");
    expect(screen.getByText("2 plans")).toBeInTheDocument();
  });

  it("doesn't call a Grok limit that already reset high usage", async () => {
    api.fleetUsage.mockResolvedValue({
      ...USAGE,
      grok: { ...USAGE.grok!, resetsAtMs: NOW - 30 * MINUTE, seenMs: NOW - 150 * MINUTE },
    });
    render(<Fleet />);
    const grok = await screen.findByLabelText("Grok");
    expect(grok).toHaveTextContent(GROK_RESET);
    expect(within(grok).getByText("Reset")).toBeInTheDocument();
    expect(within(grok).queryByText("High usage")).not.toBeInTheDocument();
    expect(within(grok).queryByRole("progressbar")).not.toBeInTheDocument();
  });

  it("says a filled-in period has reset instead of showing its old percent as current", async () => {
    const old: FleetRow = { ...EMPTY_ROWS[0], windowPct: 40, periodPct: 70, periodResetsAtMs: NOW - 2 * 24 * 60 * MINUTE, updatedAt: NOW - 3 * 24 * 60 * MINUTE };
    api.getFleetRows.mockResolvedValue([old, EMPTY_ROWS[1]]);
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    expect(await within(cursor).findByText("This period reset since you filled in 70%. Update it.")).toBeInTheDocument();
    expect(within(cursor).getByText("Reset")).toBeInTheDocument();
    expect(within(cursor).queryByRole("progressbar", { name: "Cursor period used" })).not.toBeInTheDocument();
    expect(within(cursor).getByRole("progressbar", { name: "Cursor short window used" })).toHaveAttribute("aria-valuenow", "40");
  });

  it("puts the cursor in the first field, saves on Enter and hands focus back to Update", async () => {
    const saved: FleetRow = { ...ACTIVE_ROWS[0], windowPct: 55, updatedAt: NOW };
    api.setFleetRow.mockResolvedValue([saved, ACTIVE_ROWS[1]]);
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const shortInput = within(cursor).getByLabelText("Short window % used");
    expect(shortInput).toHaveFocus();
    await userEvent.clear(shortInput);
    await userEvent.keyboard("55{Enter}");
    expect(api.setFleetRow).toHaveBeenCalledWith({ ...ACTIVE_ROWS[0], windowPct: 55 });
    expect(await within(cursor).findByText("Short window: 55% used")).toBeInTheDocument();
    await waitFor(() => expect(within(cursor).getByRole("button", { name: "Update" })).toHaveFocus());
  });

  it("renders Refresh without .cta and links invalid % fields via aria-invalid and aria-describedby", async () => {
    let resolveRows!: (rows: FleetRow[]) => void;
    api.getFleetRows.mockReturnValueOnce(new Promise<FleetRow[]>((r) => { resolveRows = r; }));
    render(<Fleet />);

    expect(screen.getByRole("button", { name: "Refresh" })).not.toHaveClass("cta");
    expect(screen.queryByLabelText("Loading coding plan")).not.toBeInTheDocument();

    resolveRows(ACTIVE_ROWS);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const shortInput = within(cursor).getByLabelText("Short window % used");
    const longInput = within(cursor).getByLabelText("This period % used");
    await userEvent.clear(shortInput);
    await userEvent.type(shortInput, "nope");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));

    expect(shortInput).toHaveAttribute("aria-invalid", "true");
    expect(shortInput).toHaveAccessibleDescription(PCT_ONLY);
    expect(longInput).not.toHaveAttribute("aria-invalid");
  });

  it("offers Try again when initial machines load fails and recovers on click", async () => {
    api.fleetMachines.mockRejectedValueOnce("machines offline").mockResolvedValueOnce([DESK]);
    api.fleetUsage.mockResolvedValue({ claude: null, grok: null });
    api.getFleetRows.mockResolvedValue(EMPTY_ROWS);
    render(<Fleet />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    await userEvent.click(retry);
    expect(await screen.findByText("desk-1")).toBeInTheDocument();
  });

  it("shows Coding plans Try again when usage load fails and recovers on retry", async () => {
    api.fleetMachines.mockResolvedValue([DESK]);
    api.fleetUsage.mockRejectedValueOnce("usage offline").mockResolvedValueOnce(USAGE);
    api.getFleetRows.mockResolvedValue(EMPTY_ROWS);
    render(<Fleet />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    expect(screen.getByRole("heading", { name: "Coding plans" })).toBeInTheDocument();
    expect(screen.getByText("Couldn’t load coding plan usage.")).toBeInTheDocument();

    await userEvent.click(retry);
    expect(await screen.findByLabelText("Claude")).toBeInTheDocument();
    expect(screen.queryByText("Couldn’t load coding plan usage.")).not.toBeInTheDocument();
    expect(api.fleetUsage).toHaveBeenCalledTimes(2);
  });

  it("guards ManualCard against duplicate saves and disables Save and Cancel while saving", async () => {
    let resolveSave!: (rows: FleetRow[]) => void;
    api.setFleetRow.mockReturnValueOnce(new Promise<FleetRow[]>((r) => { resolveSave = r; }));
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const field = within(cursor).getByLabelText("Short window % used");
    const saveBtn = within(cursor).getByRole("button", { name: "Save" });
    const cancelBtn = within(cursor).getByRole("button", { name: "Cancel" });

    act(() => {
      fireEvent.click(saveBtn);
      fireEvent.click(saveBtn);
      fireEvent.keyDown(field, { key: "Enter" });
    });

    expect(api.setFleetRow).toHaveBeenCalledTimes(1);
    expect(await within(cursor).findByRole("button", { name: "Saving…" })).toBeDisabled();
    expect(cancelBtn).toBeDisabled();

    // Escape must not close while saving.
    fireEvent.keyDown(field, { key: "Escape" });
    expect(within(cursor).getByLabelText("Short window % used")).toBeInTheDocument();

    await act(async () => {
      resolveSave([{ ...ACTIVE_ROWS[0], windowPct: 33, updatedAt: NOW }, ACTIVE_ROWS[1]]);
      await Promise.resolve();
    });
    expect(await within(cursor).findByText("Short window: 33% used")).toBeInTheDocument();
    expect(within(cursor).getByRole("button", { name: "Update" })).toBeInTheDocument();
  });

  it("ignores Enter while IME composition is active in ManualCard", async () => {
    render(<Fleet />);
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Update" }));
    const field = within(cursor).getByLabelText("Short window % used");
    fireEvent.keyDown(field, { key: "Enter", isComposing: true });
    expect(api.setFleetRow).not.toHaveBeenCalled();
    expect(within(cursor).getByRole("button", { name: "Save" })).toBeInTheDocument();
  });

  it("uses consistent Devices Join another computer copy when no machines are reported", async () => {
    api.fleetMachines.mockResolvedValue([]);
    render(<Fleet />);
    expect(
      await screen.findByText(
        "No machines reported yet. On another computer, open Devices → Join another computer, or refresh in a moment.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Share with another computer/)).not.toBeInTheDocument();
  });

  it("opens Devices from the empty and single-computer Fleet states", async () => {
    const onOpenDevices = vi.fn();
    api.fleetMachines.mockResolvedValue([]);
    const empty = render(<Fleet onOpenDevices={onOpenDevices} />);
    await userEvent.click(await screen.findByRole("button", { name: "Open Devices" }));
    expect(onOpenDevices).toHaveBeenCalledTimes(1);
    empty.unmount();

    api.fleetMachines.mockResolvedValue([DESK]);
    render(<Fleet onOpenDevices={onOpenDevices} />);
    expect(await screen.findByText(NO_OTHERS)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open Devices" }));
    expect(onOpenDevices).toHaveBeenCalledTimes(2);
  });

  it("hides Open Devices when Fleet has other computers or no Devices callback", async () => {
    render(<Fleet onOpenDevices={vi.fn()} />);
    expect(await screen.findByRole("list", { name: "Machines" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Devices" })).toBeNull();
  });

  it("reveals a hidden Cursor plan from Track another plan and fills it in", async () => {
    api.fleetMachines.mockResolvedValue([DESK]);
    api.fleetUsage.mockResolvedValue({ claude: null, grok: null });
    api.getFleetRows.mockResolvedValue(EMPTY_ROWS);
    const saved: FleetRow = {
      id: "cursor",
      windowPct: 20,
      windowResetsAtMs: null,
      periodPct: null,
      periodResetsAtMs: null,
      updatedAt: NOW,
    };
    api.setFleetRow.mockResolvedValue([saved, EMPTY_ROWS[1]]);
    render(<Fleet />);
    expect(await screen.findByRole("button", { name: "Track another plan" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Cursor")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Track another plan" }));
    await userEvent.click(screen.getByRole("button", { name: "Cursor" }));
    const cursor = await screen.findByLabelText("Cursor");
    await userEvent.click(within(cursor).getByRole("button", { name: "Fill in" }));
    await userEvent.type(within(cursor).getByLabelText("Short window % used"), "20");
    await userEvent.click(within(cursor).getByRole("button", { name: "Save" }));
    expect(api.setFleetRow).toHaveBeenCalledWith({
      id: "cursor",
      windowPct: 20,
      windowResetsAtMs: null,
      periodPct: null,
      periodResetsAtMs: null,
      updatedAt: 0,
    });
    expect(await within(cursor).findByText("Short window: 20% used")).toBeInTheDocument();
  });
});
