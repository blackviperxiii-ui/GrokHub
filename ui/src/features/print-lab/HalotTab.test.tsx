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
          tier: 2,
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

  it("cancels a confirmation without sending anything", async () => {
    const user = await open();
    await choose();
    await screen.findByText("cube.ctb · 6 B");
    await user.click(screen.getByRole("button", { name: "Upload" }));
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
    ["Pause", "Confirm pause"],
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
    const card = await screen.findByRole("region", { name: "Confirm Halot action" });
    expect(calls("halot_approve")).toHaveLength(0);
    await user.click(within(card).getByRole("button", { name: confirmation }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The printer did not confirm it.");
    expect(screen.getByRole("button", { name: button })).toBeDisabled();
    expect(calls("halot_approve")).toHaveLength(1);
  });

  it("explains how to add a printer when none is found", async () => {
    vi.mocked(call).mockResolvedValue({ printers: [], unreachable: 0 });
    render(<HalotTab />);
    expect(await screen.findByText(/No Halot resin printer found/)).toBeVisible();
  });
});
