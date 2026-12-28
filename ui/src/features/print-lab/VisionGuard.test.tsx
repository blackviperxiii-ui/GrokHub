import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { TelemetryView } from "./api";
import { captureVisionSnapshot } from "./CameraFeed";
import { VisionAlertsBanner, VisionGuard } from "./VisionGuard";
import { stopVisionMonitor, VISION_INTERVAL_MS, type VisionStatus } from "./visionMonitor";

vi.mock("../../transport", () => ({ call: vi.fn() }));
vi.mock("./CameraFeed", () => ({ captureVisionSnapshot: vi.fn() }));

const telemetry: TelemetryView = {
  name: "K2 Plus",
  reachable: true,
  error: null,
  model: "K2 Plus",
  bucket: "Moonraker",
  state: "printing",
  file: "plate.gcode",
  progressPct: 35,
  etaSecs: 420,
  layer: 12,
  layers: 40,
  nozzle: null,
  bed: null,
  chamber: null,
  thumbnail: null,
  slots: [],
  k2Plus: true,
  calibrationDefault: true,
};

let current: TelemetryView;
let status: VisionStatus;
let tier: number;

function baseStatus(): VisionStatus {
  return {
    enabled: true,
    frames: 1,
    warmupFrames: 30,
    consecutive: 0,
    score: null,
    verdict: null,
    vlmError: null,
    alert: null,
  };
}

function alertStatus(): VisionStatus {
  return {
    ...baseStatus(),
    frames: 32,
    consecutive: 2,
    score: 0.91,
    alert: {
      id: 1,
      file: "plate.gcode",
      score: 0.91,
      verdict: { verdict: "failure", reason: "Loose filament covers the bed." },
      vlmError: null,
    },
  };
}

function commands(): string[] {
  return vi.mocked(call).mock.calls.map(([command]) => command);
}

function guard() {
  return <VisionGuard printer="K2 Plus" link="192.168.1.40" telemetry={current} disabled={false} onChanged={() => {}} />;
}

async function enable() {
  fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
  await waitFor(() => expect(commands()).toContain("print_lab_vision_frame"));
}

beforeEach(() => {
  vi.resetAllMocks();
  current = { ...telemetry };
  status = baseStatus();
  tier = 2;
  vi.mocked(captureVisionSnapshot).mockResolvedValue({
    dataUrl: "data:image/jpeg;base64,/9j/2Q==",
    width: 640,
    height: 480,
  });
  vi.mocked(call).mockImplementation(async (command: string) => {
    switch (command) {
      case "print_lab_vision_start":
        return "vision-1";
      case "print_lab_telemetry":
        return current;
      case "print_lab_vision_frame":
        return status;
      case "print_lab_vision_dismiss":
        status = { ...status, alert: null, consecutive: 0 };
        return status;
      case "print_lab_vision_stop":
      case "printer_control_discard":
        return undefined;
      case "printer_control_prepare":
        return {
          id: "pause-1",
          tier,
          printer: "K2 Plus",
          address: "192.168.1.40",
          title: "Pause print",
          details: ["plate.gcode"],
          confirm: "Pause",
        };
      case "printer_control_approve":
        return { confirmed: true };
      default:
        throw new Error(`Unexpected command ${command}`);
    }
  });
});

afterEach(() => {
  act(() => stopVisionMonitor("K2 Plus"));
  cleanup();
  vi.useRealTimers();
});

describe("VisionGuard", () => {
  it("starts off and sends camera frames only after the user enables it", async () => {
    render(guard());
    expect(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" })).not.toBeChecked();
    expect(call).not.toHaveBeenCalled();
    expect(captureVisionSnapshot).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("Second opinion"), { target: { value: "Qwen3-VL-8B-Instruct-GGUF" } });
    await enable();
    expect(call).toHaveBeenCalledWith("print_lab_vision_start", {
      name: "K2 Plus",
      config: {
        enabled: true,
        obicoPort: 3333,
        dockerBridge: false,
        vlm: { model: "Qwen3-VL-8B-Instruct-GGUF", port: 8080 },
      },
    });
    expect(call).toHaveBeenCalledWith("print_lab_vision_frame", {
      session: "vision-1",
      job: { state: "printing", file: "plate.gcode", progressPct: 35, layer: 12 },
      jpeg: "/9j/2Q==",
      captureFailed: false,
    });
    expect(await screen.findByText("Warming up: 1 of 30 frames")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
    expect(call).toHaveBeenCalledWith("print_lab_vision_stop", { session: "vision-1" });
    expect(screen.queryByText("Warming up: 1 of 30 frames")).not.toBeInTheDocument();
  });

  it("keeps monitoring across unmounts and pauses only after approval", async () => {
    status = alertStatus();
    const view = render(guard());
    await enable();
    expect(await screen.findByText("Possible print failure on K2 Plus")).toBeInTheDocument();
    expect(screen.getByText("Vision model: failure. Loose filament covers the bed.")).toBeInTheDocument();
    expect(commands().filter((command) => command.startsWith("printer_control"))).toEqual([]);

    view.unmount();
    const open = vi.fn();
    const banner = render(<VisionAlertsBanner onOpen={open} />);
    fireEvent.click(screen.getByRole("button", { name: "Open Printers & CFS" }));
    expect(open).toHaveBeenCalledTimes(1);
    expect(commands()).not.toContain("print_lab_vision_stop");
    banner.unmount();

    render(guard());
    fireEvent.click(screen.getByRole("button", { name: "Review pause" }));
    fireEvent.click(await screen.findByRole("button", { name: "Not now" }));
    expect(call).toHaveBeenCalledWith("printer_control_discard", { id: "pause-1" });
    expect(commands()).not.toContain("printer_control_approve");

    fireEvent.click(screen.getByRole("button", { name: "Review pause" }));
    const approve = await screen.findByRole("button", { name: "Approve: Pause" });
    expect(call).toHaveBeenCalledWith("printer_control_prepare", {
      request: {
        printer: "K2 Plus",
        control: { kind: "pause" },
        state: "printing",
        file: "plate.gcode",
      },
    });
    expect(commands()).not.toContain("printer_control_approve");
    fireEvent.click(approve);
    expect(await screen.findByText("K2 Plus confirmed: Pause.")).toBeInTheDocument();
    expect(call).toHaveBeenCalledWith("printer_control_approve", { id: "pause-1" });

    fireEvent.click(screen.getByRole("button", { name: "Dismiss alert" }));
    await waitFor(() => expect(screen.queryByText("Possible print failure on K2 Plus")).not.toBeInTheDocument());
  });

  it("refuses a pause for a different print or without Tier-2 confirmation", async () => {
    status = alertStatus();
    render(guard());
    await enable();
    await screen.findByText("Possible print failure on K2 Plus");

    current = { ...telemetry, file: "other.gcode" };
    fireEvent.click(screen.getByRole("button", { name: "Review pause" }));
    expect(await screen.findByText(/no longer running the print/)).toBeInTheDocument();
    expect(commands()).not.toContain("printer_control_prepare");

    current = { ...telemetry };
    tier = 1;
    fireEvent.click(screen.getByRole("button", { name: "Review pause" }));
    expect(await screen.findByText(/required confirmation/)).toBeInTheDocument();
    expect(call).toHaveBeenCalledWith("printer_control_discard", { id: "pause-1" });
    expect(commands()).not.toContain("printer_control_approve");
  });

  it("reports capture failures and skips capture when the printer is paused", async () => {
    vi.useFakeTimers();
    vi.mocked(captureVisionSnapshot).mockRejectedValue(new Error("Camera offline"));
    render(guard());
    await act(async () => {
      fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText("Camera offline")).toBeInTheDocument();
    expect(call).toHaveBeenCalledWith(
      "print_lab_vision_frame",
      expect.objectContaining({ jpeg: null, captureFailed: true }),
    );

    current = { ...telemetry, state: "paused" };
    vi.mocked(captureVisionSnapshot).mockClear();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS);
    });
    expect(captureVisionSnapshot).not.toHaveBeenCalled();
    expect(screen.getByText("Waiting for a print")).toBeInTheDocument();

    act(() => stopVisionMonitor("K2 Plus"));
    vi.mocked(call).mockClear();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS * 2);
    });
    expect(call).not.toHaveBeenCalled();
  });
});
