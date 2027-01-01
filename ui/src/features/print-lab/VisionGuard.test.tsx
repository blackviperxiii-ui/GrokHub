import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { TelemetryView } from "./api";
import { captureVisionSnapshot } from "./CameraFeed";
import { DETECTOR_NOT_RUNNING, VISION_ALERT_PLAIN } from "./visionCopy";
import { VisionAlertsBanner, VisionGuard } from "./VisionGuard";
import {
  loadVisionSettings,
  reportVisionStopped,
  SAVED_PRINTER_CHANGED,
  saveVisionSettings,
  startVisionMonitor,
  stopVisionMonitor,
  VISION_INTERVAL_MS,
  type VisionStatus,
} from "./visionMonitor";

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
let installed: string[];
let probeOk: boolean;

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

function guard(printer = "K2 Plus") {
  return <VisionGuard printer={printer} link="192.168.1.40" telemetry={current} disabled={false} onChanged={() => {}} />;
}

/** Opens the settings and waits for the list of installed models. */
async function openSettings() {
  fireEvent.click(screen.getByText("Advanced detector settings"));
  await waitFor(() => expect(commands()).toContain("print_lab_vision_models"));
  await waitFor(() => expect(screen.queryByText(/Looking for vision models/)).not.toBeInTheDocument());
}

function options(): (string | null)[] {
  return within(screen.getByLabelText("Second opinion")).getAllByRole("option").map((item) => item.textContent);
}

async function enable() {
  fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
  await waitFor(() => expect(commands()).toContain("print_lab_vision_frame"));
  await waitFor(() => expect(commands()).toContain("print_lab_vision_probe"));
}

beforeEach(() => {
  vi.resetAllMocks();
  localStorage.clear();
  installed = ["Look-8B-Q4_K_M", "eyes:8b"];
  current = { ...telemetry };
  status = baseStatus();
  probeOk = true;
  vi.mocked(captureVisionSnapshot).mockResolvedValue({
    dataUrl: "data:image/jpeg;base64,/9j/2Q==",
    width: 640,
    height: 480,
  });
  vi.mocked(call).mockImplementation(async (command: string) => {
    switch (command) {
      case "print_lab_vision_models":
        return installed;
      case "print_lab_vision_probe":
        if (!probeOk) throw new Error("Couldn't reach the local Obico detector: Connection refused");
        return undefined;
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
          tier: 1,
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
    expect(screen.getByText("Advanced detector settings")).toBeInTheDocument();
    expect(screen.getByLabelText("Obico port")).not.toBeVisible();

    await openSettings();
    expect(screen.getByLabelText("Obico port")).toBeVisible();
    expect(options()).toEqual(["None", "Look-8B-Q4_K_M", "eyes:8b"]);
    fireEvent.change(screen.getByLabelText("Second opinion"), { target: { value: "eyes:8b" } });
    await enable();
    expect(call).toHaveBeenCalledWith("print_lab_vision_probe", { port: 3333 });
    expect(call).toHaveBeenCalledWith("print_lab_vision_start", {
      name: "K2 Plus",
      config: {
        enabled: true,
        obicoPort: 3333,
        dockerBridge: false,
        vlm: { model: "eyes:8b", port: 8080 },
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

  it("warns right away when the detector probe fails on turn-on", async () => {
    probeOk = false;
    render(guard());
    fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
    const missing = (await screen.findByText(DETECTOR_NOT_RUNNING)).closest(".print-lab-fault");
    expect(missing).not.toBeNull();
    expect(within(missing as HTMLElement).getByText(/Install the Obico detector with Docker/)).toBeInTheDocument();
    expect(within(missing as HTMLElement).getByRole("button", { name: "Copy setup command" })).toBeVisible();
    expect(screen.queryByText(/Couldn't reach the local Obico detector/)).not.toBeInTheDocument();
    await waitFor(() => expect(commands()).toContain("print_lab_vision_start"));
  });

  it("copies the setup command and announces success", async () => {
    probeOk = false;
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    render(guard());
    fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
    const missing = (await screen.findByText(DETECTOR_NOT_RUNNING)).closest(".print-lab-fault") as HTMLElement;
    fireEvent.click(within(missing).getByRole("button", { name: "Copy setup command" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(
        "docker run -d --name obico-ml-api --network host ghcr.io/thespaghettidetective/obico-ml-api-cpu:release",
      ),
    );
    expect(await within(missing).findByText("Setup command copied.")).toBeInTheDocument();
    expect(within(missing).getByRole("button", { name: "Copied" })).toBeInTheDocument();
  });

  it("maps detector reach errors to plain words with raw text under Details", async () => {
    vi.useFakeTimers();
    status = { ...baseStatus(), score: 0.83 };
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_vision_probe") return undefined;
      if (command === "print_lab_vision_start") return "vision-1";
      if (command === "print_lab_telemetry") return current;
      if (command === "print_lab_vision_frame") {
        throw new Error("Couldn't reach the local Obico detector: Connection refused (os error 111)");
      }
      if (command === "print_lab_vision_stop") return undefined;
      throw new Error(`Unexpected command ${command}`);
    });
    render(guard());
    await act(async () => {
      fireEvent.click(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" }));
      await vi.advanceTimersByTimeAsync(0);
    });
    const fault = screen.getByText(DETECTOR_NOT_RUNNING).closest(".print-lab-fault") as HTMLElement;
    expect(fault).not.toBeNull();
    expect(screen.getByText(/os error 111/)).not.toBeVisible();
    expect(screen.queryByText(/Last failure score/)).not.toBeInTheDocument();
    fireEvent.click(within(fault).getByText("Details"));
    expect(screen.getByText(/os error 111/)).toBeVisible();
  });

  it("restores each printer's settings after a remount, ignoring a half-typed port", async () => {
    const first = render(guard());
    await openSettings();
    fireEvent.change(screen.getByLabelText("Obico port"), { target: { value: "4444" } });
    fireEvent.click(screen.getByLabelText("Use Docker bridge networking"));
    fireEvent.change(screen.getByLabelText("Second opinion"), { target: { value: "eyes:8b" } });
    fireEvent.change(screen.getByLabelText("Vision model port"), { target: { value: "11434" } });
    fireEvent.change(screen.getByLabelText("Obico port"), { target: { value: "" } });
    first.unmount();

    const other = render(guard("Other"));
    await openSettings();
    expect(screen.getByLabelText("Obico port")).toHaveValue(3333);
    expect(screen.getByLabelText("Use Docker bridge networking")).not.toBeChecked();
    expect(screen.getByLabelText("Second opinion")).toHaveValue("");
    other.unmount();

    render(guard());
    await openSettings();
    expect(screen.getByLabelText("Obico port")).toHaveValue(4444);
    expect(screen.getByLabelText("Use Docker bridge networking")).toBeChecked();
    expect(screen.getByLabelText("Second opinion")).toHaveValue("eyes:8b");
    expect(screen.getByLabelText("Vision model port")).toHaveValue(11434);
    await enable();
    expect(call).toHaveBeenCalledWith("print_lab_vision_start", {
      name: "K2 Plus",
      config: { enabled: true, obicoPort: 4444, dockerBridge: true, vlm: { model: "eyes:8b", port: 11434 } },
    });
  });

  it("reads damaged saved settings as the defaults", () => {
    localStorage.setItem(
      "print-lab-vision-guard",
      JSON.stringify({
        "K2 Plus": { enabled: "yes", link: 42, obicoPort: 99999, dockerBridge: "yes", model: 5, modelPort: 9001 },
      }),
    );
    expect(loadVisionSettings("K2 Plus")).toEqual({
      enabled: false,
      link: "",
      obicoPort: 3333,
      dockerBridge: false,
      model: "",
      modelPort: 9001,
    });
    localStorage.setItem("print-lab-vision-guard", "{not json");
    expect(loadVisionSettings("K2 Plus")).toEqual({
      enabled: false,
      link: "",
      obicoPort: 3333,
      dockerBridge: false,
      model: "",
      modelPort: 8080,
    });
  });

  it("says when no vision model is installed and keeps a saved one that is gone", async () => {
    installed = [];
    saveVisionSettings("K2 Plus", { model: "eyes:8b" });
    render(guard());
    await openSettings();
    expect(screen.getByText(/No vision model is installed on this computer/)).toBeInTheDocument();
    expect(options()).toEqual(["None", "eyes:8b (not found)"]);
    expect(screen.getByLabelText("Second opinion")).toHaveValue("eyes:8b");
  });

  it("shows why the vision models couldn't be listed", async () => {
    vi.mocked(call).mockRejectedValue(new Error("No access"));
    render(guard());
    await openSettings();
    expect(await screen.findByText("Couldn't list the vision models: No access")).toBeInTheDocument();
    expect(options()).toEqual(["None"]);
  });

  it("shows a plain alert with the score under Details and pauses on one click", async () => {
    status = alertStatus();
    const view = render(guard());
    await enable();
    expect(await screen.findByText(VISION_ALERT_PLAIN)).toBeInTheDocument();
    expect(screen.getByText("Print: plate.gcode.")).toBeInTheDocument();
    expect(screen.getByText(/Last failure score/)).not.toBeVisible();
    expect(screen.getByText(/Vision model: failure/)).not.toBeVisible();
    const alert = screen.getByText(VISION_ALERT_PLAIN).closest("[role='alert']") as HTMLElement;
    fireEvent.click(within(alert).getByText("Details"));
    expect(screen.getByText("Last failure score: 0.91")).toBeVisible();
    expect(screen.getByText("Vision model: failure. Loose filament covers the bed.")).toBeVisible();
    expect(commands().filter((command) => command.startsWith("printer_control"))).toEqual([]);

    view.unmount();
    const open = vi.fn();
    const banner = render(<VisionAlertsBanner onOpen={open} />);
    expect(screen.getByText(VISION_ALERT_PLAIN)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open Printers & CFS" }));
    expect(open).toHaveBeenCalledTimes(1);
    expect(commands()).not.toContain("print_lab_vision_stop");
    banner.unmount();

    render(guard());
    expect(commands()).not.toContain("printer_control_prepare");
    fireEvent.click(screen.getByRole("button", { name: "Pause print" }));
    expect(await screen.findByText("K2 Plus confirmed: Pause.")).toBeInTheDocument();
    expect(call).toHaveBeenCalledWith("printer_control_prepare", {
      request: {
        printer: "K2 Plus",
        control: { kind: "pause" },
        state: "printing",
        file: "plate.gcode",
      },
    });
    expect(call).toHaveBeenCalledWith("printer_control_approve", { id: "pause-1" });

    fireEvent.click(screen.getByRole("button", { name: "Dismiss alert" }));
    await waitFor(() => expect(screen.queryByText(VISION_ALERT_PLAIN)).not.toBeInTheDocument());
  });

  it("refuses a pause for a different print", async () => {
    status = alertStatus();
    render(guard());
    await enable();
    await screen.findByText(VISION_ALERT_PLAIN);

    current = { ...telemetry, file: "other.gcode" };
    fireEvent.click(screen.getByRole("button", { name: "Pause print" }));
    expect(await screen.findByText(/no longer running the print/)).toBeInTheDocument();
    expect(commands()).not.toContain("printer_control_prepare");
    expect(screen.getByRole("button", { name: "Pause print" })).toBeEnabled();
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

  it("saves enabled and link on toggle, keeps focus, updates copy, and clears enabled on toggle off", async () => {
    render(guard());
    expect(screen.getByText(/stays on after the app restarts and watches every print/i)).toBeInTheDocument();
    expect(screen.queryByText(/turns off when the app restarts/i)).not.toBeInTheDocument();
    expect(screen.getByText("Off")).toBeInTheDocument();

    const checkbox = screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" });
    checkbox.focus();
    fireEvent.click(checkbox);
    await waitFor(() => expect(commands()).toContain("print_lab_vision_frame"));

    expect(checkbox).toBeChecked();
    expect(checkbox).toHaveFocus();
    expect(screen.getByText("On · watches every print")).toBeInTheDocument();
    expect(loadVisionSettings("K2 Plus")).toMatchObject({ enabled: true, link: "192.168.1.40" });

    fireEvent.click(checkbox);
    expect(checkbox).not.toBeChecked();
    expect(screen.getByText("Off")).toBeInTheDocument();
    expect(loadVisionSettings("K2 Plus")).toMatchObject({ enabled: false, link: "192.168.1.40" });
  });

  it("shows the saved-printer-changed alert after a skipped re-arm", () => {
    reportVisionStopped("K2 Plus", "192.168.1.99", SAVED_PRINTER_CHANGED);
    render(guard());
    expect(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" })).not.toBeChecked();
    expect(screen.getByText("Off")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(SAVED_PRINTER_CHANGED);
  });

  it("shows the re-armed state and warns when the detector is not running after startup re-arm", async () => {
    probeOk = false;
    await act(async () => {
      await startVisionMonitor("K2 Plus", "192.168.1.40", {
        enabled: true,
        obicoPort: 3333,
        dockerBridge: false,
        vlm: null,
      });
    });

    render(guard());
    expect(screen.getByRole("checkbox", { name: "Enable vision failure guard for K2 Plus" })).toBeChecked();
    expect(screen.getByText("On · watches every print")).toBeInTheDocument();
    const missing = (await screen.findByText(DETECTOR_NOT_RUNNING)).closest(".print-lab-fault");
    expect(missing).not.toBeNull();
    expect(within(missing as HTMLElement).getByRole("button", { name: "Copy setup command" })).toBeVisible();
    expect(commands().filter((command) => command.startsWith("printer_control"))).toEqual([]);
  });
});
