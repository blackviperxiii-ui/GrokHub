import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { RoutineRow } from "../../routinesApi";

vi.mock("../../transport", () => ({ inShell: () => true }));
const api = vi.hoisted(() => ({ listRoutines: vi.fn<() => Promise<RoutineRow[]>>() }));
vi.mock("../../routinesApi", () => api);

import { Routines, ROUTINES_EMPTY } from "../../Routines";

function row(over: Partial<RoutineRow>): RoutineRow {
  return {
    name: "greet",
    about: "",
    triggers: [],
    steps: 0,
    changes: [],
    changeDetails: [],
    hash: null,
    consent: null,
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

const remote = [
  row({
    name: "backup",
    about: "Copies notes",
    triggers: ["daily 02:00"],
    steps: 3,
    runsHere: false,
    ownerDeviceName: "Studio",
    remoteKind: "routine",
    remoteId: "routine:backup",
  }),
  row({
    name: "board",
    about: "summarize the workboard",
    triggers: ["weekdays 09:00"],
    on: false,
    runsHere: false,
    remoteKind: "automation",
    remoteId: "automation:auto-1",
  }),
];

describe("RemoteJobs", () => {
  it("lists jobs from other devices read-only, apart from local routines", async () => {
    api.listRoutines.mockResolvedValue([row({ consent: "read_only", steps: 1 }), ...remote]);
    render(<Routines />);
    const there = within(await screen.findByRole("region", { name: "On your other devices" }));

    const backup = within(there.getByRole("listitem", { name: "backup" }));
    expect(backup.getByText("Copies notes")).toBeInTheDocument();
    expect(backup.getByText("Routine · daily 02:00 · 3 steps")).toBeInTheDocument();
    expect(backup.getByText("Runs on Studio")).toBeInTheDocument();

    const board = within(there.getByRole("listitem", { name: "board" }));
    expect(board.getByText("Automation · weekdays 09:00 · Off")).toBeInTheDocument();
    expect(board.getByText("Runs on another device")).toBeInTheDocument();

    expect(there.queryAllByRole("button")).toHaveLength(0);
    expect(there.queryAllByRole("switch")).toHaveLength(0);
    const here = within(screen.getByRole("listitem", { name: "greet" }));
    expect(here.getByRole("button", { name: "Run now" })).toBeInTheDocument();
  });

  it("still says there are no local routines when only remote ones exist", async () => {
    api.listRoutines.mockResolvedValue(remote);
    render(<Routines />);
    expect(await screen.findByText(ROUTINES_EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: "board" })).toBeInTheDocument();
  });
});
