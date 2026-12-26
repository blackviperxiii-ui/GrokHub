import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PrintLab } from "./PrintLab";
import * as api from "./api";

vi.mock("./api", () => ({
  printLabFleet: vi.fn(),
  printLabTelemetry: vi.fn(),
  printLabModels: vi.fn(),
  printLabPreview: vi.fn(),
  printLabBlenderPreviews: vi.fn(),
  printLabFilament: vi.fn(),
}));

vi.mock("./Viewport", () => ({
  Viewport: ({
    picked,
    onPickedChange,
  }: {
    picked?: string;
    onPickedChange?: (model: string) => void;
  }) => (
    <div>
      <p>Viewport pane {picked ? `(${picked})` : "(default)"}</p>
      <button type="button" onClick={() => onPickedChange?.("bracket.stl")}>
        Select bracket.stl
      </button>
      <button type="button" onClick={() => onPickedChange?.("")}>
        Clear model
      </button>
    </div>
  ),
}));

describe("PrintLab", () => {
  beforeEach(() => {
    vi.mocked(api.printLabBlenderPreviews).mockReset();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      name: "K2 Plus",
      reachable: true,
      error: null,
      model: "K2 Plus",
      bucket: "Moonraker",
      state: "idle",
      file: null,
      progressPct: 0,
      etaSecs: null,
      layer: null,
      layers: null,
      nozzle: { now: 24, target: 0 },
      bed: { now: 23, target: 0 },
      chamber: null,
      thumbnail: null,
      slots: [
        {
          boxId: 1,
          slotId: 0,
          state: "rfid",
          material: "PLA",
          name: "Hyper PLA",
          color: "#112233",
          percent: 80,
          selected: true,
        },
      ],
      k2Plus: true,
      calibrationDefault: true,
    });
    vi.mocked(api.printLabModels).mockResolvedValue([]);
    vi.mocked(api.printLabBlenderPreviews).mockResolvedValue({ shots: [] });
    vi.mocked(api.printLabFilament).mockResolvedValue({
      spools: [{ id: "a", material: "PLA", color: "#112233", grams: 800, printer: "K2 Plus" }],
    });
  });

  it("renders the four tabs and opens each pane", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(screen.getByRole("tab", { name: "Viewport" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Slicer" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Printers & CFS" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Filament Ledger" })).toBeVisible();
    expect(screen.getByText(/Viewport pane/)).toBeVisible();
    expect(await screen.findByText(/Headless Blender previews appear here/)).toBeVisible();
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    expect(screen.getByText(/Slicing stays in a later phase/)).toBeVisible();

    await user.click(screen.getByRole("tab", { name: "Printers & CFS" }));
    expect(await screen.findByRole("heading", { name: "K2 Plus" })).toBeVisible();
    expect(screen.getByLabelText("K2 Plus webcam")).toBeVisible();
    expect(screen.getByText(/Box 1 slot 1: PLA/)).toBeVisible();
    expect(screen.getByRole("switch", { name: "K2 Plus calibration" })).toHaveAttribute("aria-checked", "true");

    await user.click(screen.getByRole("tab", { name: "Filament Ledger" }));
    expect(await screen.findByText(/PLA #112233/)).toBeVisible();
  });

  it("passes the selected Viewport model to HeadlessPreviews", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(await screen.findByText(/Headless Blender previews appear here/)).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenCalledWith(undefined);

    await user.click(screen.getByRole("button", { name: "Select bracket.stl" }));
    expect(await screen.findByText("Viewport pane (bracket.stl)")).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenLastCalledWith("bracket.stl");

    await user.click(screen.getByRole("button", { name: "Clear model" }));
    expect(await screen.findByText("Viewport pane (default)")).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenLastCalledWith(undefined);
  });
});
