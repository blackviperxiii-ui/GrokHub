import { render, screen, waitFor, within } from "@testing-library/react";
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
    mocked.mockImplementation(async (command: string) => {
      if (command === "printer_control_prepare") {
        cards += 1;
        return {
          id: `card-${cards}`,
          tier: 2,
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
    ["printing", "Cancel print", { kind: "cancel" }],
    ["printing", "Turn light on", { kind: "light", on: true }],
    ["idle", "Home", { kind: "home", axes: "all" }],
    ["printing", "Exclude RIGHT_CUBE", { kind: "exclude_object", name: "RIGHT_CUBE" }],
  ])("while %s, %s sends only after approval", async (state, button, control) => {
    const user = userEvent.setup();
    const { onChanged } = show({ state });
    expect(mocked).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: button }));
    const card = await approval();
    expect(mocked).toHaveBeenCalledWith("printer_control_prepare", {
      request: { printer: "K2 Plus", control, state, file: "two-parts.gcode" },
    });
    expect(calls("printer_control_approve")).toHaveLength(0);
    expect(card).toHaveTextContent("K2 Plus (192.168.1.40)");

    await user.click(within(card).getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(calls("printer_control_approve")).toEqual([["printer_control_approve", { id: "card-1" }]]);
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("sets only the entered temperatures and discards a declined card", async () => {
    const user = userEvent.setup();
    show();
    await user.type(screen.getByLabelText("Nozzle target (°C)"), "225");
    await user.type(screen.getByLabelText("Chamber target (°C)"), "0");
    await user.click(screen.getByRole("button", { name: "Set temperatures" }));
    let card = await approval();
    expect(calls("printer_control_prepare")[0]).toEqual([
      "printer_control_prepare",
      {
        request: {
          printer: "K2 Plus",
          control: { kind: "temps", nozzle: 225, bed: null, chamber: 0 },
          state: "printing",
          file: "two-parts.gcode",
        },
      },
    ]);
    await user.click(within(card).getByRole("button", { name: "Not now" }));
    expect(mocked).toHaveBeenCalledWith("printer_control_discard", { id: "card-1" });
    expect(calls("printer_control_approve")).toHaveLength(0);

    await user.clear(screen.getByLabelText("Nozzle target (°C)"));
    await user.type(screen.getByLabelText("Nozzle target (°C)"), "400");
    await user.click(screen.getByRole("button", { name: "Set temperatures" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Nozzle takes a whole number from 0 to 350 °C.");
    expect(calls("printer_control_prepare")).toHaveLength(1);

    await user.clear(screen.getByLabelText("Nozzle target (°C)"));
    await user.click(screen.getByRole("button", { name: "Set temperatures" }));
    card = await approval();
    await user.click(within(card).getByRole("button", { name: "Approve: Send control" }));
    await waitFor(() => expect(screen.getByLabelText("Chamber target (°C)")).toHaveValue(null));
  });

  it("reports failed and unconfirmed controls without sending them again", async () => {
    const user = userEvent.setup();
    const base = mocked.getMockImplementation();
    if (!base) throw new Error("missing transport mock");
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

    await user.click(screen.getByRole("button", { name: "Pause" }));
    await user.dblClick(within(await approval()).getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("It may have run");
    expect(calls("printer_control_approve")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Pause" }));
    await user.click(within(await approval()).getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByRole("status")).toHaveTextContent("K2 Plus hasn't confirmed it");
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
    const { rerender, onChanged, unmount } = show({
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
    await approval();
    expect(calls("printer_control_prepare")[0]?.[1]).toEqual({
      request: {
        printer: "K2 Plus",
        control: { kind: "home", axes: "z" },
        state: "idle",
        file: "two-parts.gcode",
      },
    });
    unmount();
    expect(mocked).toHaveBeenCalledWith("printer_control_discard", { id: "card-1" });
    expect(calls("printer_control_approve")).toHaveLength(0);
  });

  it("offers only pause and cancel for a resin printer", () => {
    show({ bucket: "Halot", light: undefined });
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Pause", "Cancel print"]);
  });
});
