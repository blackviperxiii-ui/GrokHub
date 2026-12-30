import { Activity } from "react";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { call, subscribe } from "../../transport";
import { HalotTab } from "./HalotTab";
import type { HalotAction, HalotProgress, HalotStatus } from "./halotApi";

vi.mock("../../transport", () => ({
  call: vi.fn(),
  subscribe: vi.fn(),
  inShell: () => false,
}));

const warning =
  "On CL-60 / Halot One, uploading deletes all existing .cxdlp, .cxline and .bak files in the transfer directory.";

let status: HalotStatus;
let progress: ((update: HalotProgress) => void) | undefined;
let approval: () => Promise<unknown>;

function idle(): HalotStatus {
  return {
    state: "idle",
    stateLabel: "idle",
    file: null,
    progressPct: null,
    layer: null,
    layers: null,
    etaSecs: null,
    error: null,
    busy: false,
    uploaded: null,
    upload: null,
    result: null,
    canUpload: true,
    canPause: false,
    canStop: false,
  };
}

function calls(command: string) {
  return vi.mocked(call).mock.calls.filter(([name]) => name === command);
}

beforeEach(() => {
  status = idle();
  progress = undefined;
  approval = async () => {
    status = {
      ...status,
      uploaded: "cube.ctb",
      result: { ok: true, message: "Uploaded cube.ctb. The print has not started." },
    };
    return status.result;
  };
  vi.mocked(call).mockReset();
  vi.mocked(subscribe).mockReset();
  vi.mocked(subscribe).mockImplementation(async (_event, handler) => {
    progress = handler as (update: HalotProgress) => void;
    return () => undefined;
  });
  vi.mocked(call).mockImplementation(async (command, args) => {
    switch (command) {
      case "halot_printers":
        return {
          printers: args?.scan
            ? [
                {
                  id: "saved:Resin",
                  name: "Resin",
                  address: "192.168.1.60",
                  model: null,
                  saved: true,
                },
                {
                  id: "found:192.168.1.61",
                  name: "Bench resin",
                  address: "192.168.1.61",
                  model: null,
                  saved: false,
                },
              ]
            : [
                {
                  id: "saved:Resin",
                  name: "Resin",
                  address: "192.168.1.60",
                  model: null,
                  saved: true,
                },
              ],
          unreachable: 0,
        };
      case "halot_status":
        return status;
      case "halot_select_data":
        return { id: "file-1", name: args?.name, size: 6 };
      case "halot_prepare": {
        const request = args?.request as { action: HalotAction };
        const uploads = request.action === "upload" || request.action === "upload_and_start";
        return {
          id: "card-1",
          tier: request.action === "upload" || request.action === "pause" ? 1 : 2,
          printer: "Resin",
          address: "192.168.1.60",
          action: request.action,
          file: "cube.ctb",
          checks: [{ what: "Printer", verdict: "pass", detail: "It is idle." }],
          warning: uploads ? warning : null,
        };
      }
      case "halot_approve":
        return approval();
      case "halot_discard":
        return undefined;
      default:
        throw new Error(`Unexpected command ${command}`);
    }
  });
});

async function open() {
  const user = userEvent.setup();
  render(<HalotTab />);
  await screen.findByText("idle");
  return user;
}

async function choose(name = "cube.ctb") {
  const input = screen.getByLabelText("Choose resin file", { selector: "input" });
  fireEvent.change(input, {
    target: { files: [new File([new Uint8Array([1, 2, 3, 4, 5, 6])], name)] },
  });
}

describe("HalotTab", () => {
  it("lists discovered Halot printers and offers only resin files", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Find Halot printers" }));
    await screen.findByRole("option", { name: /Bench resin/ });
    await user.selectOptions(screen.getByLabelText("Halot printer"), "found:192.168.1.61");
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("halot_status", { printer: "found:192.168.1.61" }),
    );
    expect(screen.getByLabelText("Choose resin file", { selector: "input" })).toHaveAttribute(
      "accept",
      ".cxdlp,.cxdlpv4,.ctb",
    );

    await choose("model.gcode");
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Choose a .cxdlp, .cxdlpv4 or .ctb file.",
    );
    expect(calls("halot_select_data")).toHaveLength(0);

    for (const name of ["one.cxdlp", "two.cxdlpv4", "three.ctb"]) {
      await choose(name);
      expect(await screen.findByText(`${name} · 6 B`)).toBeVisible();
    }
    expect(calls("halot_prepare")).toHaveLength(0);
  });

  it("requires both safety checks before uploading and shows transfer progress", async () => {
    const user = await open();
    await choose();
    await screen.findByText("cube.ctb · 6 B");
    await user.click(screen.getByRole("button", { name: "Upload and start" }));
    const card = await screen.findByRole("region", { name: "Confirm Halot action" });
    expect(within(card).getByText(warning)).toBeVisible();
    const confirm = within(card).getByRole("button", { name: "Confirm upload and start" });
    expect(confirm).toBeDisabled();
    expect(calls("halot_approve")).toHaveLength(0);

    await user.click(
      within(card).getByRole("checkbox", {
        name: "The vat has resin, the film is intact, and the last print is off the plate.",
      }),
    );
    expect(confirm).toBeDisabled();
    await user.click(within(card).getByRole("checkbox", { name: /I understand/ }));
    expect(confirm).toBeEnabled();

    let finish: (value: unknown) => void = () => undefined;
    approval = () =>
      new Promise((resolve) => {
        finish = resolve;
      });
    await user.click(confirm);
    act(() => {
      progress?.({ address: "192.168.1.60", file: "cube.ctb", sent: 3, total: 6 });
      progress?.({ address: "192.168.1.99", file: "other.ctb", sent: 6, total: 6 });
    });
    expect(screen.getByRole("progressbar", { name: "Upload progress" })).toHaveAttribute(
      "value",
      "3",
    );
    expect(screen.getByText("cube.ctb: 3 B of 6 B (50%)")).toBeVisible();
    expect(calls("halot_approve")).toEqual([
      [
        "halot_approve",
        { id: "card-1", confirmation: { vatFilmPlate: true, overwrite: true } },
      ],
    ]);
    await act(async () => {
      status = {
        ...status,
        result: { ok: true, message: "Uploaded cube.ctb and started the print." },
      };
      finish(status.result);
    });
    expect(await screen.findByText("Uploaded cube.ctb and started the print.")).toBeVisible();
  });

  it("uploads on one click, with progress and the result inline", async () => {
    const user = await open();
    await choose();
    await screen.findByText("cube.ctb · 6 B");
    expect(screen.getByText(/An upload can replace files on the printer/)).toBeVisible();
    let finish = () => {};
    approval = () =>
      new Promise((resolve) => {
        finish = () => {
          status = {
            ...status,
            uploaded: "cube.ctb",
            result: { ok: true, message: "Uploaded cube.ctb. The print has not started." },
          };
          resolve(status.result);
        };
      });

    await user.click(screen.getByRole("button", { name: "Upload" }));
    await waitFor(() => expect(calls("halot_approve")).toHaveLength(1));
    expect(calls("halot_prepare")).toEqual([
      ["halot_prepare", { request: { printer: "saved:Resin", action: "upload", fileId: "file-1" } }],
    ]);
    expect(screen.queryByRole("region", { name: "Confirm Halot action" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Upload" })).toBeDisabled();
    act(() => progress?.({ address: "192.168.1.60", file: "cube.ctb", sent: 3, total: 6 }));
    expect(screen.getByText("cube.ctb: 3 B of 6 B (50%)")).toBeVisible();

    await act(async () => finish());
    expect(await screen.findByText("Uploaded cube.ctb. The print has not started.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Start uploaded file" })).toBeEnabled();
    expect(calls("halot_approve")).toHaveLength(1);
  });

  it("shows a failed upload inline and lets the user try again", async () => {
    const user = await open();
    await choose();
    await screen.findByText("cube.ctb · 6 B");
    approval = async () => {
      throw new Error("The printer didn't answer.");
    };
    await user.click(screen.getByRole("button", { name: "Upload" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The printer didn't answer.");
    expect(screen.queryByRole("region", { name: "Confirm Halot action" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Upload" })).toBeEnabled();
  });

  it("cancels a confirmation without sending anything", async () => {
    const user = await open();
    await choose();
    await screen.findByText("cube.ctb · 6 B");
    await user.click(screen.getByRole("button", { name: "Upload and start" }));
    const card = await screen.findByRole("region", { name: "Confirm Halot action" });
    await user.click(within(card).getByRole("button", { name: "Cancel" }));
    expect(call).toHaveBeenCalledWith("halot_discard", { id: "card-1" });
    expect(calls("halot_approve")).toHaveLength(0);
    expect(screen.queryByRole("region", { name: "Confirm Halot action" })).not.toBeInTheDocument();
  });

  it("starts an uploaded file only after the vat check", async () => {
    status = { ...idle(), uploaded: "cube.ctb" };
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Start uploaded file" }));
    const card = await screen.findByRole("region", { name: "Confirm Halot action" });
    const confirm = within(card).getByRole("button", { name: "Confirm start" });
    expect(confirm).toBeDisabled();
    await user.click(within(card).getByRole("checkbox"));
    await user.click(confirm);
    await waitFor(() => expect(calls("halot_approve")).toHaveLength(1));
  });

  it.each([
    ["Pause", null],
    ["Stop", "Confirm stop"],
  ])("sends %s once and does not retry a failure", async (button, confirmation) => {
    status = {
      ...idle(),
      state: "printing",
      stateLabel: "printing",
      file: "cube.ctb",
      layer: 2,
      layers: 10,
      canUpload: false,
      canPause: true,
      canStop: true,
    };
    const user = userEvent.setup();
    render(<HalotTab />);
    await screen.findByText("printing");
    approval = async () => {
      status = {
        ...status,
        canPause: button === "Pause" ? false : status.canPause,
        canStop: button === "Stop" ? false : status.canStop,
        result: { ok: false, message: "The printer did not confirm it." },
      };
      return status.result;
    };
    await user.click(screen.getByRole("button", { name: button }));
    if (confirmation) {
      const card = await screen.findByRole("region", { name: "Confirm Halot action" });
      expect(calls("halot_approve")).toHaveLength(0);
      await user.click(within(card).getByRole("button", { name: confirmation }));
    }
    expect(await screen.findByRole("alert")).toHaveTextContent("The printer did not confirm it.");
    expect(screen.queryByRole("region", { name: "Confirm Halot action" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: button })).toBeDisabled();
    expect(calls("halot_approve")).toHaveLength(1);
  });

  it("isn't stuck when a stop finishes or a card is open while the page is hidden", async () => {
    status = {
      ...idle(),
      state: "printing",
      stateLabel: "printing",
      file: "cube.ctb",
      canUpload: false,
      canPause: true,
      canStop: true,
    };
    const user = userEvent.setup();
    // App.tsx keeps Print Lab in an <Activity>: hidden runs cleanups and keeps state.
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <HalotTab />
      </Activity>
    );
    const { rerender } = render(page("visible"));
    await screen.findByText("printing");
    let finish = () => {};
    approval = () =>
      new Promise((resolve) => {
        finish = () => resolve({ ok: true, message: "Stopped." });
      });

    await user.click(screen.getByRole("button", { name: "Stop" }));
    await screen.findByRole("region", { name: "Confirm Halot action" });
    rerender(page("hidden"));
    expect(call).toHaveBeenCalledWith("halot_discard", { id: "card-1" });
    rerender(page("visible"));
    expect(screen.queryByRole("region", { name: "Confirm Halot action" })).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled());

    await user.click(screen.getByRole("button", { name: "Stop" }));
    await user.click(await screen.findByRole("button", { name: "Confirm stop" }));
    await waitFor(() => expect(calls("halot_approve")).toHaveLength(1));
    rerender(page("hidden"));
    await act(async () => finish());
    rerender(page("visible"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled());
    expect(screen.queryByText("Working…")).not.toBeInTheDocument();
  });

  it("checks a silent printer less often, at once on Refresh, and never while hidden", async () => {
    vi.useFakeTimers();
    try {
      status = { ...idle(), state: null, stateLabel: "offline", error: "No answer." };
      const page = (mode: "visible" | "hidden") => <Activity mode={mode}><HalotTab /></Activity>;
      const { rerender } = render(page("visible"));
      const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
      await wait(0);
      expect(calls("halot_status")).toHaveLength(1);
      await wait(9_999);
      expect(calls("halot_status")).toHaveLength(1);
      await wait(1);
      expect(calls("halot_status")).toHaveLength(2);
      await wait(19_999);
      expect(calls("halot_status")).toHaveLength(2);
      fireEvent.click(screen.getByRole("button", { name: "Refresh status" }));
      await wait(0);
      expect(calls("halot_status")).toHaveLength(3);
      await wait(10_000);
      expect(calls("halot_status")).toHaveLength(4);
      rerender(page("hidden"));
      await wait(10 * 60_000);
      expect(calls("halot_status")).toHaveLength(4);
    } finally {
      vi.useRealTimers();
    }
  });

  it("explains how to add a printer when none is found", async () => {
    vi.mocked(call).mockResolvedValue({ printers: [], unreachable: 0 });
    render(<HalotTab />);
    expect(await screen.findByText(/No Halot resin printer found/)).toBeVisible();
  });

  it("inspects a resin file for islands and suction cups and surfaces missing UVtoolsCmd", async () => {
    const base = vi.mocked(call).getMockImplementation()!;
    vi.mocked(call).mockImplementation(async (command, args) => {
      if (command === "print_lab_resin_inspect") {
        return {
          fileId: "file-1",
          fileName: "cube.ctb",
          format: "ctb",
          properties: {
            format: "ctb",
            layerCount: 3,
            layerHeightMm: 0.05,
            bottomLayerCount: 4,
            exposureTimeS: 2.5,
            bottomExposureTimeS: 25,
            resolutionX: 4096,
            resolutionY: 2560,
            printTimeS: 3720,
            resinVolumeMl: 12.4,
            machineName: "HALOT-MAGE",
            rawProperties: {},
          },
          issues: {
            islands: 2,
            suctionCups: 1,
            resinTraps: 0,
            overhangs: 0,
            totalIssues: 3,
            layersWithIssues: [2, 3],
            items: [
              { kind: "island", layer: 2, summary: "Layer 2: Island detected" },
              { kind: "suction_cup", layer: 3, summary: "Layer 3: Suction cup detected" },
            ],
          },
        };
      }
      return base(command, args);
    });

    const user = await open();
    await choose("cube.ctb");
    await screen.findByText("cube.ctb · 6 B");

    await user.click(screen.getByRole("button", { name: "Inspect file" }));
    const panel = await screen.findByRole("region", { name: "Resin inspection" });
    expect(within(panel).getByText("Islands: 2")).toBeVisible();
    expect(within(panel).getByText("Suction cups: 1")).toBeVisible();
    expect(within(panel).getByText("Resin traps: 0")).toBeVisible();
    expect(within(panel).getByText("4096×2560")).toBeVisible();
    expect(within(panel).getByText("1h 2m")).toBeVisible();
    expect(within(panel).getByText("Layer 2: Island detected")).toBeVisible();
    expect(call).toHaveBeenCalledWith("print_lab_resin_inspect", { fileId: "file-1" });

    vi.mocked(call).mockImplementationOnce(async () => {
      throw new Error("UVtoolsCmd isn't installed.");
    });
    await user.click(screen.getByRole("button", { name: "Inspect file" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("UVtoolsCmd isn't installed.");
  });

  it("extracts layers and scrubs PNG previews with issue-layer jumps", async () => {
    const base = vi.mocked(call).getMockImplementation()!;
    vi.mocked(call).mockImplementation(async (command, args) => {
      if (command === "print_lab_resin_extract_layers") {
        return {
          fileId: "file-1",
          totalLayers: 3,
          layersWithIssues: [3],
        };
      }
      if (command === "print_lab_resin_layer") {
        const layer = Number(args?.layer ?? 0);
        return {
          index: layer,
          totalLayers: 3,
          pngBase64: `UE5HX0xBWUVSXz${layer}`,
          issues:
            layer === 2
              ? [{ kind: "suction_cup", layer: 3, summary: "Layer 3: Suction cup" }]
              : [],
        };
      }
      return base(command, args);
    });

    const user = await open();
    await choose("cube.ctb");
    await screen.findByText("cube.ctb · 6 B");

    await user.click(screen.getByRole("button", { name: "Preview layers" }));
    const preview = await screen.findByRole("region", { name: "Layer preview" });
    expect(await within(preview).findByRole("img", { name: "Layer 1 of 3" })).toHaveAttribute(
      "src",
      "data:image/png;base64,UE5HX0xBWUVSXz0",
    );
    expect(within(preview).getByRole("button", { name: "Previous layer" })).toBeDisabled();

    await user.click(within(preview).getByRole("button", { name: "Next layer" }));
    expect(await within(preview).findByRole("img", { name: "Layer 2 of 3" })).toBeVisible();

    await user.click(within(preview).getByRole("button", { name: "Next issue layer" }));
    expect(await within(preview).findByRole("img", { name: "Layer 3 of 3" })).toBeVisible();
    expect(within(preview).getByText("Layer 3: Suction cup")).toBeVisible();

    fireEvent.change(within(preview).getByLabelText("Layer scrubber"), { target: { value: "1" } });
    expect(await within(preview).findByRole("img", { name: "Layer 1 of 3" })).toBeVisible();
    expect(call).toHaveBeenCalledWith("print_lab_resin_layer", { fileId: "file-1", layer: 0 });
  });

  it("converts a resin file and selects the converted output", async () => {
    const base = vi.mocked(call).getMockImplementation()!;
    vi.mocked(call).mockImplementation(async (command, args) => {
      if (command === "print_lab_resin_convert") {
        return {
          file: { id: "file-2", name: "cube.cxdlpv4", size: 12 },
          targetFormat: args?.targetFormat,
          bytesLen: 12,
        };
      }
      return base(command, args);
    });

    const user = await open();
    await choose("cube.ctb");
    await screen.findByText("cube.ctb · 6 B");

    expect(screen.getByLabelText("Convert format")).toHaveValue("cxdlpv4");
    await user.click(screen.getByRole("button", { name: "Convert" }));
    expect(await screen.findByText("Converted to cube.cxdlpv4.")).toBeVisible();
    expect(screen.getByText("cube.cxdlpv4 · 12 B")).toBeVisible();
    expect(call).toHaveBeenCalledWith("print_lab_resin_convert", {
      fileId: "file-1",
      targetFormat: "cxdlpv4",
    });
  });
});
