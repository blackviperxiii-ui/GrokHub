import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import type { CfsBoxView } from "./api";
import { CfsTray } from "./CfsTray";
import type { CfsSlot } from "./cfsTrayApi";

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
  vi.mocked(call).mockResolvedValue({ confirmed: true });
});

async function saveBlack() {
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Edit A2" }));
  const form = screen.getByRole("form", { name: "Edit A2 filament" });
  fireEvent.change(within(form).getByLabelText("Color hex"), { target: { value: "#000000" } });
  await user.click(within(form).getByRole("button", { name: "Save" }));
  return user;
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

  it("writes a manual spool as soon as it is saved", async () => {
    const changed = vi.fn();
    show("idle", changed);
    await saveBlack();

    expect(await screen.findByText("A2 was updated on K2 Plus.")).toBeVisible();
    expect(vi.mocked(call).mock.calls).toEqual([
      [
        "cfs_tray_edit",
        {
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
        },
      ],
    ]);
    expect(changed).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("form", { name: "Edit A2 filament" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Edit A2" })).toBeEnabled();
  });

  it("keeps the form after a failed write and does not retry it", async () => {
    show();
    vi.mocked(call).mockRejectedValueOnce("The printer turned the spool edit down.");
    const user = await saveBlack();
    expect(await screen.findByRole("alert")).toHaveTextContent("The printer turned the spool edit down.");
    expect(call).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Color hex")).toHaveValue("#000000");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Cancel edit" }));
    expect(screen.getByRole("button", { name: "Edit A2" })).toBeEnabled();
  });

  it.each([
    ["becomes RFID", { state: "rfid" }],
    ["gets another spool", { name: "Blue PETG", color: "#0000ff" }],
  ])("blocks saving when the slot %s", async (_, change) => {
    const view = show();
    await userEvent.click(screen.getByRole("button", { name: "Edit A2" }));
    view.rerender(
      <CfsTray
        printer="K2 Plus"
        slots={slots.map((s) => (s.boxId === 1 && s.slotId === 1 ? { ...s, ...change } : s))}
        boxes={boxes}
        printerState="idle"
      />,
    );
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByRole("alert")).toHaveTextContent("This slot changed since you opened the editor.");
    expect(call).not.toHaveBeenCalled();
  });

  it("blocks editing during a print", () => {
    show("printing");
    expect(screen.getByRole("button", { name: "Edit A2" })).toBeDisabled();
    expect(call).not.toHaveBeenCalled();
  });
});
