import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { FilamentTab } from "./FilamentTab";
import * as ledgerApi from "./ledgerApi";
import type { PastPrint, PrintHistoryView, Resin, Spool } from "./ledgerApi";

vi.mock("./api", () => ({ printLabFleet: vi.fn() }));
vi.mock("./ledgerApi", async (original) => ({
  ...(await original<typeof ledgerApi>()),
  ratePrint: vi.fn(),
  printLabFilament: vi.fn(),
  saveSpool: vi.fn(() => Promise.resolve()),
  removeSpool: vi.fn(() => Promise.resolve()),
  saveResin: vi.fn(() => Promise.resolve()),
  removeResin: vi.fn(() => Promise.resolve()),
  printHistory: vi.fn(),
  countPrint: vi.fn(),
  cloneSlice: vi.fn(),
}));

const RED: Spool = {
  id: "red", name: "Hyper PLA", vendor: "Creality", material: "PLA", color: "#ff0000", grams: 640, capacity: 1000,
  printer: "K2", slot: { boxId: 1, slotId: 0 }, tag: { kind: "grams", percent: 40, grams: 400, off: true },
};
const SHELF: Spool = {
  id: "shelf", name: "", vendor: "", material: "PETG", color: "", grams: 300, capacity: null,
  printer: "", slot: null, tag: { kind: "byHand" },
};
const BOTTLE: Resin = {
  id: "grey", name: "", vendor: "", kind: "Standard", color: "#808080", ml: 700, capacity: 1000, printer: "",
};
const CUBE: PastPrint = {
  key: "creality:5:5", name: "cube", end: "finished", cause: null, started: 1_790_000_000, ended: 1_790_003_600,
  printSecs: 3600, fileKept: false,
  spent: [{
    tool: 0, material: "PLA", color: "#ff0000", grams: 12.5, from: "slicer",
    taken: { spool: "red", grams: 12.5, atMs: 1 }, byHand: false,
  }],
};
const HISTORY: PrintHistoryView = {
  jobs: [CUBE],
  totals: { jobs: 7, printSecs: 7200, filamentMm: 5000 },
  untracked: [],
  error: null,
};

async function open() {
  const user = userEvent.setup();
  render(<FilamentTab onOpenClone={vi.fn()} />);
  await screen.findByRole("region", { name: "Filament" });
  return user;
}

describe("FilamentTab", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [
        { name: "K2", link: "192.168.1.40", lan: true, k2Plus: true },
        { name: "Shop", link: "192.168.1.41", lan: true, k2Plus: false },
      ],
    });
    vi.mocked(ledgerApi.printLabFilament).mockResolvedValue({ spools: [RED, SHELF], resins: [BOTTLE] });
    vi.mocked(ledgerApi.printHistory).mockResolvedValue(HISTORY);
    vi.mocked(ledgerApi.saveSpool).mockResolvedValue(undefined);
  });

  it("adds a spool that has no RFID tag with the weight the person gives", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Add spool" }));
    const form = within(screen.getByRole("form", { name: "Add spool" }));
    await user.type(form.getByLabelText("Material"), "ABS");
    await user.type(form.getByLabelText("Color"), "#1E90FF");
    await user.type(form.getByLabelText("Grams left"), "420");
    await user.click(form.getByRole("button", { name: "Save" }));
    expect(ledgerApi.saveSpool).toHaveBeenCalledWith({
      material: "ABS", name: "", vendor: "", color: "#1E90FF", printer: "", slot: null, capacity: 1000, grams: 420,
    });
    await waitFor(() => expect(screen.queryByRole("form")).not.toBeInTheDocument());
  });

  it("keeps the form open with the reason when a save is refused", async () => {
    vi.mocked(ledgerApi.saveSpool).mockRejectedValue(new Error("Box 1 slot 1 already has a spool"));
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Edit PETG" }));
    const form = within(screen.getByRole("form", { name: "Edit spool" }));
    await user.click(form.getByRole("button", { name: "Save" }));
    expect(await form.findByRole("alert")).toHaveTextContent("Box 1 slot 1 already has a spool");
    expect(form.getByRole("button", { name: "Save" })).toBeEnabled();
  });

  it("leaves the weight out of an edit that didn't change it", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Edit Creality Hyper PLA" }));
    const form = within(screen.getByRole("form", { name: "Edit spool" }));
    expect(form.getByLabelText("CFS slot")).toHaveDisplayValue("box 1 slot 1");
    await user.clear(form.getByLabelText("Name"));
    await user.type(form.getByLabelText("Name"), "Matte");
    await user.click(form.getByRole("button", { name: "Save" }));
    expect(ledgerApi.saveSpool).toHaveBeenCalledWith({
      id: "red", material: "PLA", name: "Matte", vendor: "Creality", color: "#ff0000", printer: "K2",
      slot: { boxId: 1, slotId: 0 }, capacity: 1000,
    });
  });

  it("saves measured values by nozzle without weighing the spool again", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Edit Creality Hyper PLA" }));
    const form = within(screen.getByRole("form", { name: "Edit spool" }));
    await user.click(form.getByText("Calibration measurements (optional)"));
    const diameter = form.getByLabelText("Nozzle diameter (mm)");
    await user.type(diameter, "0.4");
    await user.type(form.getByLabelText("Measured pressure advance (s)"), "0.032");
    await user.type(form.getByLabelText("Flow ratio"), "0.98");
    await user.type(form.getByLabelText("Max volumetric flow (mm³/s)"), "16");
    await user.type(form.getByLabelText("Measured size (% of designed size)"), "99");
    await user.clear(diameter);
    await user.type(diameter, "0.6");
    expect(form.getByLabelText("Flow ratio")).toHaveValue(null);
    await user.click(form.getByRole("button", { name: "0.4 mm" }));
    expect(form.getByLabelText("Flow ratio")).toHaveValue(0.98);
    await user.click(form.getByRole("button", { name: "Save" }));
    const [edit] = vi.mocked(ledgerApi.saveSpool).mock.calls[0];
    expect(edit.grams).toBeUndefined();
    expect(edit.measurements).toEqual([{
      printer: "K2", material: "PLA", nozzle: 0.4, pressureAdvance: 0.032, flowRatio: 0.98,
      maxVolumetricSpeed: 16, shrinkagePct: 99,
    }]);
  });

  it("shows unitless measurements for correction and clears only the selected pair", async () => {
    vi.mocked(ledgerApi.printLabFilament).mockResolvedValue({ spools: [{
      ...RED, calibrations: [
        { printer: "K2", nozzle: 0.4, material: "PLA", flowRatio: 1.01, shrinkagePct: 1, measuredAtMs: 5 },
        { printer: "K2", nozzle: 0.6, material: "PLA", flowRatio: 1.02, measuredAtMs: 6 },
      ],
    }], resins: [] });
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Edit Creality Hyper PLA" }));
    const form = within(screen.getByRole("form", { name: "Edit spool" }));
    await user.click(form.getByText("Calibration measurements (optional)"));
    expect(form.getByText(/Unknown size units.*XY 1/)).toBeVisible();
    expect(form.getByLabelText("Measured size (% of designed size)")).toHaveValue(null);
    expect(form.getByLabelText("Flow ratio")).toHaveValue(1.01);
    await user.click(form.getByRole("button", { name: "Clear measurements" }));
    expect(form.getByLabelText("Flow ratio")).toHaveValue(null);
    await user.click(form.getByRole("button", { name: "Save" }));
    expect(ledgerApi.saveSpool).toHaveBeenCalledWith(expect.objectContaining({
      id: RED.id, measurements: [{ printer: "K2", material: "PLA", nozzle: 0.4 }],
    }));
  });

  it("shows an RFID mismatch and takes the RFID weight on request", async () => {
    const user = await open();
    const card = within(screen.getByRole("listitem", { name: "Creality Hyper PLA" }));
    expect(card.getByRole("note")).toHaveTextContent("RFID says 40%, about 400 g. That doesn’t match the ledger.");
    await user.click(card.getByRole("button", { name: "Use 400 g" }));
    expect(ledgerApi.saveSpool).toHaveBeenCalledWith({ id: "red", grams: 400 });
    expect(within(screen.getByRole("listitem", { name: "PETG" })).getByText(/No RFID reading/)).toBeVisible();
  });

  it("offers to track a loaded spool that isn't in the ledger", async () => {
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({
      ...HISTORY,
      untracked: [{ slot: { boxId: 1, slotId: 1 }, material: "PETG", name: "", vendor: "", color: "#0000ff", rfidPercent: 50 },
        { slot: { boxId: 1, slotId: 2 }, material: "ASA", name: "", vendor: "", color: "#00ff00", rfidPercent: null }],
    });
    const user = await open();
    // Tracking another slot starts its form afresh.
    await user.click(await screen.findByRole("button", { name: "Track the spool in box 1 slot 2" }));
    expect(screen.getByLabelText("Grams left")).toHaveValue(500);
    const seen = within(await screen.findByRole("listitem", { name: "Not tracked: box 1 slot 3" }));
    expect(seen.getByText("No RFID tag, so its weight has to come from you.")).toBeVisible();
    await user.click(seen.getByRole("button", { name: "Track the spool in box 1 slot 3" }));
    const form = within(screen.getByRole("form", { name: "Add spool" }));
    expect(form.getByLabelText("Material")).toHaveValue("ASA");
    expect(form.getByLabelText("CFS slot")).toHaveDisplayValue("box 1 slot 3");
    expect(form.getByLabelText("Grams left")).toHaveValue(null);
  });

  it("asks before removing, and edits resin", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Remove PETG" }));
    expect(ledgerApi.removeSpool).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Confirm remove" }));
    expect(ledgerApi.removeSpool).toHaveBeenCalledWith("shelf");

    await user.click(screen.getByRole("button", { name: "Edit Standard" }));
    const form = within(screen.getByRole("form", { name: "Edit resin" }));
    await user.clear(form.getByLabelText("Milliliters left"));
    await user.type(form.getByLabelText("Milliliters left"), "550");
    await user.click(form.getByRole("button", { name: "Save" }));
    expect(ledgerApi.saveResin).toHaveBeenCalledWith({
      id: "grey", name: "", vendor: "", kind: "Standard", color: "#808080", printer: "", ml: 550, capacity: 1000,
    });
  });

  it("shows how each print ended and moves its filament to another spool", async () => {
    const jam: PastPrint = {
      ...CUBE, key: "creality:9:9", name: "vase", end: "failed", cause: "Nozzle clogged", spent: [],
    };
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ ...HISTORY, jobs: [jam, CUBE] });
    vi.mocked(ledgerApi.countPrint).mockResolvedValue([
      { ...CUBE, spent: [{ ...CUBE.spent[0], taken: null, byHand: true }] },
    ]);
    const user = await open();
    const failed = within(await screen.findByRole("listitem", { name: "vase" }));
    expect(failed.getByText("Failed")).toBeVisible();
    expect(failed.getByText("Nozzle clogged")).toBeVisible();
    expect(screen.getByText(/7 prints, 2 h 0 min and 5 m/)).toBeVisible();
    // The printer keeps no file to clone, and the page says so.
    expect(screen.queryByRole("button", { name: /Clone the slice/ })).not.toBeInTheDocument();
    expect(screen.getByText(/needs a printer that shares its files/)).toBeVisible();

    const picker = screen.getByLabelText("Spool used for PLA 1 in cube");
    expect(picker).toHaveValue("red");
    await user.selectOptions(picker, "Don’t count it");
    // Moving through the list with the keyboard changes nothing by itself.
    expect(ledgerApi.countPrint).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Apply the spool for PLA 1 in cube" }));
    expect(ledgerApi.countPrint).toHaveBeenCalledWith("K2", "creality:5:5", 0, null);
    await waitFor(() => expect(screen.getByLabelText("Spool used for PLA 1 in cube")).toHaveValue("none"));
  });

  it("shows saved prints with the reason when a printer can't be read, for each printer", async () => {
    vi.mocked(ledgerApi.printHistory).mockImplementation((printer) =>
      Promise.resolve(printer === "Shop" ? { ...HISTORY, totals: null, error: "It is off." } : HISTORY));
    const user = await open();
    const history = within(screen.getByRole("region", { name: "Print history" }));
    await user.selectOptions(history.getByLabelText("Printer"), "Shop");
    expect(await history.findByRole("alert")).toHaveTextContent("Shop wasn’t read, so new prints aren’t counted yet: It is off.");
    expect(history.getByRole("listitem", { name: "cube" })).toBeVisible();
    const reads = vi.mocked(ledgerApi.printHistory).mock.calls.length;
    await user.click(history.getByRole("button", { name: "Try again" }));
    expect(vi.mocked(ledgerApi.printHistory).mock.calls.slice(reads)).toEqual([["Shop"]]);
  });

  it("asks inline how an ended print turned out, saves one press, and takes it back with the next", async () => {
    const running: PastPrint = { ...CUBE, key: "creality:6:6", name: "vase", end: "running", ended: null };
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ ...HISTORY, jobs: [running, CUBE] });
    vi.mocked(ledgerApi.ratePrint).mockImplementation((_printer, _job, outcome) => (
      Promise.resolve([running, { ...CUBE, rating: outcome && { outcome, atMs: 9 } }])
    ));
    const user = await open();
    const asked = await screen.findByRole("group", { name: "How did cube turn out?" });
    expect(screen.queryByRole("group", { name: "How did vase turn out?" })).not.toBeInTheDocument();
    expect(within(asked).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Great",
      "Stringing",
      "Adhesion issue",
      "Support marks",
      "Warping",
      "Fused joints",
      "Poor overhangs",
      "Under-extrusion",
      "Over-extrusion",
      "Layer shift",
      "Spaghetti",
    ]);

    vi.mocked(ledgerApi.printLabFilament).mockResolvedValue({
      spools: [{ ...RED, went: [{ outcome: "great", times: 1 }, { outcome: "stringing", times: 2 }] }, SHELF], resins: [],
    });
    await user.click(within(asked).getByRole("button", { name: "Stringing" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("K2", "creality:5:5", "stringing");
    await waitFor(() => expect(within(asked).getByRole("button", { name: "Stringing" })).toHaveAttribute("aria-pressed", "true"));
    expect(asked).toHaveTextContent("The next Auto-Tune for this filament allows for it.");
    expect(await screen.findByText("Recent prints: Great, Stringing ×2")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(within(asked).getByRole("button", { name: "Stringing" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("K2", "creality:5:5", null);
    await waitFor(() => expect(within(asked).getByRole("button", { name: "Stringing" })).toHaveAttribute("aria-pressed", "false"));
  });

  it("shows a Vision Guard badge with single-click Confirm without modals", async () => {
    const tagged: PastPrint = {
      ...CUBE,
      rating: { outcome: "spaghetti", atMs: 12, source: "vision" },
    };
    const running: PastPrint = {
      ...CUBE,
      key: "creality:6:6",
      name: "vase",
      end: "running",
      ended: null,
      rating: { outcome: "layerShift", atMs: 13, source: "vision" },
    };
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ ...HISTORY, jobs: [running, tagged] });
    vi.mocked(ledgerApi.ratePrint).mockImplementation((_printer, _job, outcome) => (
      Promise.resolve([running, { ...tagged, rating: outcome ? { outcome, atMs: 20, source: "user" } : null }])
    ));

    const user = await open();
    expect(await screen.findByText("Vision Guard detected: Layer shift")).toBeVisible();
    const asked = await screen.findByRole("group", { name: "How did cube turn out?" });
    expect(within(asked).getByText("Vision Guard: Spaghetti")).toBeVisible();
    expect(within(asked).getByText(/Detected by Vision Guard/)).toBeVisible();

    await user.click(within(asked).getByRole("button", { name: "Confirm Vision Guard rating Spaghetti for cube" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("K2", "creality:5:5", "spaghetti");
    await waitFor(() => expect(within(asked).queryByText("Vision Guard: Spaghetti")).toBeNull());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("clears or overrides a Vision Guard rating in one click", async () => {
    const tagged: PastPrint = {
      ...CUBE,
      rating: { outcome: "spaghetti", atMs: 12, source: "vision" },
    };
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ ...HISTORY, jobs: [tagged] });
    vi.mocked(ledgerApi.ratePrint).mockImplementation((_printer, _job, outcome) => (
      Promise.resolve([{ ...tagged, rating: outcome ? { outcome, atMs: 20, source: "user" } : null }])
    ));

    const user = await open();
    const asked = await screen.findByRole("group", { name: "How did cube turn out?" });
    await user.click(within(asked).getByRole("button", { name: "Clear Vision Guard rating for cube" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("K2", "creality:5:5", null);
    await waitFor(() => expect(within(asked).queryByText("Vision Guard: Spaghetti")).toBeNull());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("overrides a Vision Guard rating directly with another outcome pill", async () => {
    const tagged: PastPrint = {
      ...CUBE,
      rating: { outcome: "spaghetti", atMs: 12, source: "vision" },
    };
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ ...HISTORY, jobs: [tagged] });
    vi.mocked(ledgerApi.ratePrint).mockImplementation((_printer, _job, outcome) => (
      Promise.resolve([{ ...tagged, rating: outcome ? { outcome, atMs: 20, source: "user" } : null }])
    ));

    const user = await open();
    const asked = await screen.findByRole("group", { name: "How did cube turn out?" });
    await user.click(within(asked).getByRole("button", { name: "Layer shift" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("K2", "creality:5:5", "layerShift");
    await waitFor(() => expect(within(asked).queryByText("Vision Guard: Spaghetti")).toBeNull());
    expect(within(asked).getByRole("button", { name: "Layer shift" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});
