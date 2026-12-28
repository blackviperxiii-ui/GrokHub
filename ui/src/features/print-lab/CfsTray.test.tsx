import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { CfsBoxView } from "./api";
import { CfsTray } from "./CfsTray";
import type { CfsSlot, MaterialEdit } from "./cfsTrayApi";

vi.mock("../../transport", () => ({ call: vi.fn() }));

const boxes: CfsBoxView[] = [
  { id: 0, kind: "spool_holder", temp: null, humidity: null, error: null },
  { id: 1, kind: "cfs", temp: null, humidity: null, error: null },
];

const slots: CfsSlot[] = [
  {
    boxId: 0,
    slotId: 0,
    state: "manual",
    material: "TPU",
    name: "External TPU",
    color: "#111111",
    percent: 100,
    selected: true,
  },
  {
    boxId: 1,
    slotId: 0,
    state: "rfid",
    material: "PLA",
    name: "Hyper PLA",
    color: "#ff0000",
    percent: 80,
    selected: true,
  },
  {
    boxId: 1,
    slotId: 1,
    state: "manual",
    material: "PETG",
    name: "Gray PETG",
    vendor: "Generic",
    color: "#808080",
    percent: 45,
    selected: false,
    editStatus: 0,
    needsEdit: true,
    minTemp: 220,
    maxTemp: 250,
  },
  {
    boxId: 1,
    slotId: 2,
    state: "empty",
    material: "",
    name: "",
    color: null,
    percent: null,
    selected: false,
  },
  {
    boxId: 1,
    slotId: 3,
    state: "manual",
    material: "",
    name: "",
    color: null,
    percent: null,
    selected: false,
    editStatus: 0,
    unread: true,
  },
];

const slot = (label: string) => screen.getByRole("listitem", { name: `${label} slot` });

function show(printerState = "idle", onChanged = vi.fn()) {
  return render(
    <CfsTray
      printer="K2 Plus"
      slots={slots}
      boxes={boxes}
      printerState={printerState}
      onChanged={onChanged}
    />,
  );
}

beforeEach(() => {
  vi.mocked(call).mockReset();
  vi.mocked(call).mockImplementation(async (command, args) => {
    if (command === "cfs_tray_prepare") {
      const request = args?.request as {
        boxId: number;
        slotId: number;
        edit: MaterialEdit;
      };
      return {
        id: "card-1",
        tier: 2,
        printer: "K2 Plus",
        address: "192.168.1.40",
        boxId: request.boxId,
        slotId: request.slotId,
        previousMaterial: "PETG",
        previousName: "Gray PETG",
        previousColor: "#808080",
        edit: request.edit,
        wireColor: `#0${request.edit.color.slice(1)}`,
      };
    }
    if (command === "cfs_tray_approve") return { confirmed: true };
    return undefined;
  });
});

async function openReview() {
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Edit A2" }));
  const form = screen.getByRole("form", { name: "Edit A2 filament" });
  fireEvent.change(within(form).getByLabelText("Color hex"), { target: { value: "#000000" } });
  await user.click(within(form).getByRole("button", { name: "Review change" }));
  const card = await screen.findByRole("group", { name: "Approve A2 change" });
  return { user, card };
}

describe("CfsTray", () => {
  it("shows A1–A4, unread filament, and an empty external holder", () => {
    show();
    expect(slot("A1")).toHaveTextContent("RFID");
    expect(slot("A1")).toHaveTextContent("80% remaining");
    expect(slot("A1")).toHaveTextContent("Feeding");
    expect(within(slot("A1")).getByRole("img", { name: "Color #ff0000" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Edit A1" })).not.toBeInTheDocument();

    expect(slot("A2")).toHaveTextContent("Manual");
    expect(slot("A2")).toHaveTextContent("Needs edit");
    expect(slot("A2")).toHaveTextContent("45% remaining");

    expect(slot("A3")).toHaveTextContent("Empty");
    expect(slot("A3")).not.toHaveTextContent("Needs edit");
    expect(screen.queryByRole("button", { name: "Edit A3" })).not.toBeInTheDocument();

    expect(slot("A4")).toHaveTextContent("Unread filament");
    expect(slot("A4")).toHaveTextContent("Use Rescan on the printer");
    expect(slot("A4")).not.toHaveTextContent("Empty");

    expect(screen.getByText("External spool holder: Empty")).toBeVisible();
    expect(screen.queryByText("External TPU")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rescan from app (experimental)" })).toBeDisabled();
    expect(call).not.toHaveBeenCalled();
  });

  it("keeps the external spool visible on a printer without a CFS", () => {
    render(<CfsTray printer="Printer" slots={[slots[0]]} boxes={[boxes[0]]} printerState="idle" />);
    expect(screen.getByText("External spool holder: TPU · #111111 · 100% remaining · Feeding")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Edit/ })).not.toBeInTheDocument();
  });

  it("writes a manual spool only after the approval card is approved", async () => {
    const changed = vi.fn();
    show("idle", changed);
    const { user, card } = await openReview();

    expect(call).toHaveBeenCalledTimes(1);
    expect(call).toHaveBeenCalledWith("cfs_tray_prepare", {
      request: {
        printer: "K2 Plus",
        boxId: 1,
        slotId: 1,
        edit: {
          material: "PETG",
          vendor: "Generic",
          name: "Gray PETG",
          color: "#000000",
          minTemp: 220,
          maxTemp: 250,
        },
        expected: {
          state: "manual",
          material: "PETG",
          name: "Gray PETG",
          color: "#808080",
        },
      },
    });
    expect(card).toHaveTextContent("#000000");
    await user.click(within(card).getByRole("button", { name: "Approve and write" }));
    expect(await screen.findByText("A2 was updated on K2 Plus.")).toBeVisible();
    expect(call).toHaveBeenCalledWith("cfs_tray_approve", { id: "card-1" });
    expect(changed).toHaveBeenCalledTimes(1);
  });

  it("discards a cancelled approval without writing", async () => {
    show();
    const { user, card } = await openReview();
    await user.click(within(card).getByRole("button", { name: "Cancel" }));
    expect(call).toHaveBeenCalledWith("cfs_tray_discard", { id: "card-1" });
    expect(vi.mocked(call).mock.calls.map(([command]) => command)).not.toContain("cfs_tray_approve");
    expect(screen.queryByRole("group", { name: "Approve A2 change" })).not.toBeInTheDocument();
  });

  it("shows a failed write once and does not retry it", async () => {
    show();
    const { user, card } = await openReview();
    vi.mocked(call).mockRejectedValueOnce("The printer turned the spool edit down.");
    await user.click(within(card).getByRole("button", { name: "Approve and write" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The printer turned the spool edit down.");
    await waitFor(() =>
      expect(
        vi.mocked(call).mock.calls.filter(([command]) => command === "cfs_tray_approve"),
      ).toHaveLength(1),
    );
    expect(screen.queryByRole("group", { name: "Approve A2 change" })).not.toBeInTheDocument();
  });

  it("blocks approval when the slot becomes RFID and blocks editing during a print", async () => {
    const view = show();
    await openReview();
    view.rerender(
      <CfsTray
        printer="K2 Plus"
        slots={slots.map((s) => (s.boxId === 1 && s.slotId === 1 ? { ...s, state: "rfid" } : s))}
        boxes={boxes}
        printerState="idle"
      />,
    );
    expect(screen.getByRole("button", { name: "Approve and write" })).toBeDisabled();
    view.unmount();
    expect(call).toHaveBeenCalledWith("cfs_tray_discard", { id: "card-1" });

    show("printing");
    expect(screen.getByRole("button", { name: "Edit A2" })).toBeDisabled();
  });
});
