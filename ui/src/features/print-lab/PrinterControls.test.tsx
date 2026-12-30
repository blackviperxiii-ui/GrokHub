import { Activity } from "react";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { TelemetryView } from "./api";
import { PrinterControls } from "./PrinterControls";

vi.mock("../../transport", () => ({ call: vi.fn() }));

const telemetry = (overrides: Partial<TelemetryView> = {}): TelemetryView => ({
  name: "K2 Plus",
  reachable: true,
  error: null,
  model: "K2 Plus",
  bucket: "Moonraker",
  state: "printing",
  file: "two-parts.gcode",
  progressPct: 20,
  etaSecs: 600,
  layer: 10,
  layers: 50,
  nozzle: { now: 215, target: 220 },
  bed: { now: 50, target: 50 },
  chamber: { now: 30, target: 35 },
  thumbnail: null,
  slots: [],
  k2Plus: true,
  calibrationDefault: true,
  light: false,
  excludeObject: {
    objects: ["LEFT_CUBE", "RIGHT_CUBE"],
    excluded: [],
    current: "LEFT_CUBE",
  },
  ...overrides,
});

const mocked = vi.mocked(call);
let cards = 0;

function calls(command: string) {
  return mocked.mock.calls.filter(([name]) => name === command);
}

function show(overrides: Partial<TelemetryView> = {}) {
  const onChanged = vi.fn();
  const view = render(
    <PrinterControls printer="K2 Plus" telemetry={telemetry(overrides)} disabled={false} onChanged={onChanged} />,
  );
  return { ...view, onChanged };
}

async function approval() {
  return screen.findByRole("group", { name: "Approve printer control for K2 Plus" });
}

describe("PrinterControls", () => {
  beforeEach(() => {
    cards = 0;
    mocked.mockReset();
    mocked.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "printer_control_prepare") {
        cards += 1;
        const { control } = args?.request as { control: { kind: string } };
        return {
          id: `card-${cards}`,
          tier: control.kind === "cancel" || control.kind === "exclude_object" ? 2 : 1,
          printer: "K2 Plus",
          address: "192.168.1.40",
          title: "Confirm this printer control?",
          details: ["Print: two-parts.gcode"],
          confirm: "Send control",
        };
      }
      if (command === "printer_control_approve") return { confirmed: true };
      return undefined;
    });
  });

  it.each([
    ["printing", "Pause", { kind: "pause" }],
    ["paused", "Resume", { kind: "resume" }],
    ["printing", "Turn light on", { kind: "light", on: true }],
    ["idle", "Home", { kind: "home", axes: "all" }],
  ])("while %s, %s runs on the click with no approval card", async (state, button, control) => {
    const { onChanged } = show({ state });
    const headings = screen.getAllByRole("heading").length;
    // Two clicks in one frame, before the button can be disabled.
    act(() => {
      screen.getByRole("button", { name: button }).click();
      screen.getByRole("button", { name: button }).click();
    });
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(mocked.mock.calls).toEqual([
      ["printer_control_prepare", { request: { printer: "K2 Plus", control, state, file: "two-parts.gcode" } }],
      ["printer_control_approve", { id: "card-1" }],
    ]);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(screen.getAllByRole("heading")).toHaveLength(headings);
    expect(screen.getByRole("button", { name: button })).toBeEnabled();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["Cancel print", { kind: "cancel" }],
    ["Exclude RIGHT_CUBE", { kind: "exclude_object", name: "RIGHT_CUBE" }],
  ])("%s sends only after approval", async (button, control) => {
    const user = userEvent.setup();
    const { onChanged } = show();
    await user.click(screen.getByRole("button", { name: button }));
    const card = await approval();
    expect(mocked.mock.calls).toEqual([
      [
        "printer_control_prepare",
        { request: { printer: "K2 Plus", control, state: "printing", file: "two-parts.gcode" } },
      ],
    ]);
    expect(card).toHaveTextContent("K2 Plus (192.168.1.40)");

    await user.dblClick(within(card).getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(calls("printer_control_approve")).toEqual([["printer_control_approve", { id: "card-1" }]]);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("sets only the entered temperatures", async () => {
    const user = userEvent.setup();
    show();
    await user.type(screen.getByLabelText("Nozzle target (°C)"), "400");
    await user.click(screen.getByRole("button", { name: "Set temperatures" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Nozzle takes a whole number from 0 to 350 °C.");
    expect(mocked).not.toHaveBeenCalled();

    await user.clear(screen.getByLabelText("Nozzle target (°C)"));
    await user.type(screen.getByLabelText("Nozzle target (°C)"), "225");
    await user.type(screen.getByLabelText("Chamber target (°C)"), "0");
    await user.click(screen.getByRole("button", { name: "Set temperatures" }));
    await waitFor(() => expect(screen.getByLabelText("Chamber target (°C)")).toHaveValue(null));
    expect(mocked.mock.calls).toEqual([
      [
        "printer_control_prepare",
        {
          request: {
            printer: "K2 Plus",
            control: { kind: "temps", nozzle: 225, bed: null, chamber: 0 },
            state: "printing",
            file: "two-parts.gcode",
          },
        },
      ],
      ["printer_control_approve", { id: "card-1" }],
    ]);
  });

  it("closes the cancel card on Not now and leaves every control usable", async () => {
    const user = userEvent.setup();
    show();
    await user.click(screen.getByRole("button", { name: "Cancel print" }));
    await user.click(within(await approval()).getByRole("button", { name: "Not now" }));
    expect(mocked).toHaveBeenLastCalledWith("printer_control_discard", { id: "card-1" });
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    for (const name of ["Pause", "Cancel print", "Turn light on", "Set temperatures"]) {
      expect(screen.getByRole("button", { name })).toBeEnabled();
    }
    expect(calls("printer_control_approve")).toHaveLength(0);
  });

  it("an open cancel card doesn't lock the other controls", async () => {
    const user = userEvent.setup();
    show();
    await user.click(screen.getByRole("button", { name: "Cancel print" }));
    await approval();
    await user.click(screen.getByRole("button", { name: "Turn light on" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(calls("printer_control_discard")).toEqual([["printer_control_discard", { id: "card-1" }]]);
    expect(calls("printer_control_approve")).toEqual([["printer_control_approve", { id: "card-2" }]]);
  });

  it.each([
    ["Turn light on", "succeeds"],
    ["Turn light on", "fails"],
    ["Cancel print", "succeeds"],
    ["Cancel print", "fails"],
  ])("%s that %s while the page is hidden doesn't stay stuck", async (button, outcome) => {
    const user = userEvent.setup();
    const base = mocked.getMockImplementation()!;
    let settle = () => {};
    mocked.mockImplementation((command, args) =>
      command === "printer_control_approve"
        ? new Promise((resolve, reject) => {
            settle = () => (outcome === "fails" ? reject("The printer closed the connection.") : resolve({ confirmed: true }));
          })
        : base(command, args),
    );
    // App.tsx keeps Print Lab in an <Activity>: hidden runs cleanups and keeps state.
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <PrinterControls printer="K2 Plus" telemetry={telemetry()} disabled={false} onChanged={() => {}} />
      </Activity>
    );
    const { rerender } = render(page("visible"));
    await user.click(screen.getByRole("button", { name: button }));
    if (button === "Cancel print") {
      await user.click(within(await approval()).getByRole("button", { name: "Approve: Send control" }));
    }
    await waitFor(() => expect(calls("printer_control_approve")).toHaveLength(1));
    expect(screen.getByRole("button", { name: "Pause" })).toBeDisabled();

    rerender(page("hidden"));
    await act(async () => settle());
    rerender(page("visible"));
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    for (const name of ["Pause", "Cancel print", "Turn light on", "Set temperatures"]) {
      expect(screen.getByRole("button", { name })).toBeEnabled();
    }
  });

  it("drops an open card when the page is hidden", async () => {
    const user = userEvent.setup();
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <PrinterControls printer="K2 Plus" telemetry={telemetry()} disabled={false} onChanged={() => {}} />
      </Activity>
    );
    const { rerender } = render(page("visible"));
    await user.click(screen.getByRole("button", { name: "Cancel print" }));
    await approval();
    rerender(page("hidden"));
    expect(mocked).toHaveBeenLastCalledWith("printer_control_discard", { id: "card-1" });
    rerender(page("visible"));
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(calls("printer_control_approve")).toHaveLength(0);
  });

  it("discards a cancel card that arrives while the page is hidden", async () => {
    const user = userEvent.setup();
    const base = mocked.getMockImplementation()!;
    let arrive = () => {};
    mocked.mockImplementation(async (command, args) => {
      if (command === "printer_control_prepare") await new Promise<void>((resolve) => (arrive = resolve));
      return base(command, args);
    });
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <PrinterControls printer="K2 Plus" telemetry={telemetry()} disabled={false} onChanged={() => {}} />
      </Activity>
    );
    const { rerender } = render(page("visible"));
    await user.click(screen.getByRole("button", { name: "Cancel print" }));
    rerender(page("hidden"));
    await act(async () => arrive());
    expect(mocked).toHaveBeenLastCalledWith("printer_control_discard", { id: "card-1" });
    rerender(page("visible"));
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel print" })).toBeEnabled();
  });

  it("reports failed and unconfirmed controls without sending them again", async () => {
    const user = userEvent.setup();
    const base = mocked.getMockImplementation()!;
    let attempts = 0;
    mocked.mockImplementation(async (command, args) => {
      if (command === "printer_control_approve") {
        attempts += 1;
        if (attempts === 1) throw new Error("It may have run, so look at the printer before doing anything else.");
        return { confirmed: false };
      }
      return base(command, args);
    });
    const { rerender, onChanged } = show();

    await user.click(screen.getByRole("button", { name: "Cancel print" }));
    await user.click(within(await approval()).getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("It may have run");
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(calls("printer_control_approve")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Pause" }));
    expect(await screen.findByText(/K2 Plus hasn't confirmed it/)).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(calls("printer_control_approve")).toHaveLength(2);

    rerender(
      <PrinterControls
        printer="K2 Plus"
        telemetry={telemetry({ reachable: false })}
        disabled
        onChanged={onChanged}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("K2 Plus hasn't confirmed it");
    expect(screen.getByRole("button", { name: "Pause" })).toBeDisabled();
  });

  it("limits controls by printer state and excludes objects only while printing", async () => {
    const user = userEvent.setup();
    const { rerender, onChanged } = show({
      light: true,
      excludeObject: {
        objects: ["LEFT_CUBE", "RIGHT_CUBE"],
        excluded: ["RIGHT_CUBE"],
        current: "LEFT_CUBE",
      },
    });
    expect(screen.getByRole("button", { name: "Home" })).toBeDisabled();
    expect(screen.getByText("Excluded")).toBeVisible();
    expect(screen.getByRole("button", { name: "Exclude LEFT_CUBE" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Turn light off" })).toBeEnabled();

    rerender(
      <PrinterControls printer="K2 Plus" telemetry={telemetry({ state: "idle" })} disabled={false} onChanged={onChanged} />,
    );
    expect(screen.getByRole("button", { name: "Pause" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Cancel print" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Exclude LEFT_CUBE" })).toBeDisabled();
    await user.selectOptions(screen.getByLabelText("Home axes"), "z");
    await user.click(screen.getByRole("button", { name: "Home" }));
    await screen.findByText("K2 Plus confirmed: Send control.");
    expect(calls("printer_control_prepare")[0]?.[1]).toEqual({
      request: {
        printer: "K2 Plus",
        control: { kind: "home", axes: "z" },
        state: "idle",
        file: "two-parts.gcode",
      },
    });
  });

  it("offers only pause and cancel for a resin printer", () => {
    show({ bucket: "Halot", light: undefined });
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Pause", "Cancel print"]);
  });
});
