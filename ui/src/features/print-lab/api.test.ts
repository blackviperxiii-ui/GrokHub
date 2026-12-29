import { beforeEach, describe, expect, it, vi } from "vitest";
import { call, callBytes, sendBytes } from "../../transport";
import {
  printLabAddPrinter,
  printLabDelete,
  printLabDiscoverPrinters,
  printLabImportDropped,
  printLabPreview,
  printLabPurge,
  printLabInspectMesh,
  printLabCancelMeshInspection,
  printLabRepairMesh,
  printLabRemovePrinter,
  printLabRestore,
  printLabTrash,
} from "./api";

vi.mock("../../transport", () => ({ call: vi.fn(), callBytes: vi.fn(), sendBytes: vi.fn(), subscribe: vi.fn() }));

describe("Print Lab library API", () => {
  beforeEach(() => {
    vi.mocked(call).mockReset();
    vi.mocked(callBytes).mockReset();
    vi.mocked(sendBytes).mockReset();
    vi.mocked(call).mockResolvedValue(undefined);
  });

  it("sends a dropped file's own bytes, with its name in a header", async () => {
    const file = new File([new Uint8Array([0, 1, 2, 255])], "grün part.stl");
    await printLabImportDropped(file);
    expect(sendBytes).toHaveBeenCalledTimes(1);
    const [command, bytes, headers] = vi.mocked(sendBytes).mock.calls[0];
    expect(command).toBe("print_lab_import_dropped");
    expect([...new Uint8Array(bytes)]).toEqual([0, 1, 2, 255]);
    expect(headers).toEqual({ "x-file-name": "gr%C3%BCn%20part.stl" });
  });

  it("asks for a preview as bytes, and for the sample without a name", async () => {
    await printLabPreview("part.stl");
    await printLabPreview();
    expect(vi.mocked(callBytes).mock.calls).toEqual([
      ["print_lab_preview", { name: "part.stl" }],
      ["print_lab_preview", { name: null }],
    ]);
  });

  it("rejects oversized dropped files before sending them", async () => {
    const file = new File(["x"], "huge.stl");
    Object.defineProperty(file, "size", { value: 128 * 1024 * 1024 + 1 });
    await expect(printLabImportDropped(file)).rejects.toThrow("That model is over 128 MiB.");
    expect(sendBytes).not.toHaveBeenCalled();
  });

  it("sends confirmation with a delete request", async () => {
    await printLabDelete("splits/bar/part.stl");
    expect(call).toHaveBeenCalledWith("print_lab_delete_model", {
      name: "splits/bar/part.stl",
      confirmed: true,
    });
  });

  it("lists, restores and purges deleted models", async () => {
    await printLabTrash();
    expect(call).toHaveBeenCalledWith("print_lab_trash");
    await printLabRestore("1000-1/part.stl");
    expect(call).toHaveBeenCalledWith("print_lab_restore_model", { id: "1000-1/part.stl" });
    await printLabPurge("1000-1/part.stl");
    expect(call).toHaveBeenCalledWith("print_lab_purge_model", {
      id: "1000-1/part.stl",
      confirmed: true,
    });
  });

  it("passes the explicit selected volume to inspection and repair", async () => {
    await printLabInspectMesh("part.stl", [350, 350, 350], false, "check-1");
    expect(call).toHaveBeenLastCalledWith("print_lab_inspect_mesh", { name: "part.stl", buildVolumeMm: [350, 350, 350], install: false, requestId: "check-1" });
    await printLabInspectMesh("part.stl", [220, 220, 250], true, "check-2");
    expect(call).toHaveBeenLastCalledWith("print_lab_inspect_mesh", { name: "part.stl", buildVolumeMm: [220, 220, 250], install: true, requestId: "check-2" });
    await printLabCancelMeshInspection("check-1");
    expect(call).toHaveBeenLastCalledWith("print_lab_cancel_mesh_inspection", { requestId: "check-1" });
    await printLabRepairMesh("part.stl", [220, 220, 250]);
    expect(call).toHaveBeenLastCalledWith("print_lab_repair_mesh", { name: "part.stl", buildVolumeMm: [220, 220, 250] });
  });

  it("routes fleet add, remove, and discover commands", async () => {
    await printLabAddPrinter("K2 Plus", "192.168.1.40");
    expect(call).toHaveBeenCalledWith("print_lab_add_printer", {
      name: "K2 Plus",
      address: "192.168.1.40",
    });

    await printLabRemovePrinter("K2 Plus");
    expect(call).toHaveBeenCalledWith("print_lab_remove_printer", { name: "K2 Plus" });

    await printLabDiscoverPrinters();
    expect(call).toHaveBeenCalledWith("print_lab_discover_printers");
  });
});

describe("Print Lab output events", () => {
  it("subscribes to files saved by agent tools", async () => {
    const { subscribe } = await import("../../transport");
    const { onPrintLabOutput } = await import("./api");
    const stop = vi.fn();
    vi.mocked(subscribe).mockResolvedValue(stop);
    const handler = vi.fn();
    await expect(onPrintLabOutput(handler)).resolves.toBe(stop);
    expect(subscribe).toHaveBeenCalledWith("print-lab://output-written", handler);
  });
});
