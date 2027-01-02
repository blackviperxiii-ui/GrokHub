import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FilesHelpers } from "./pcFilesApi";

const api = vi.hoisted(() => ({
  pickFolder: vi.fn<(title?: string) => Promise<string | null>>(),
  getPcFiles: vi.fn(),
  setPcFilesSwitch: vi.fn(),
  setPcFolders: vi.fn(),
  setPcModelsFolder: vi.fn(),
  addPcPrinter: vi.fn(),
  findPcPrinters: vi.fn(),
  removePcPrinter: vi.fn(),
  setPcPrinterOn: vi.fn(),
  pcTidyReview: vi.fn(),
  pcTidyTrash: vi.fn(),
  pcResumeRows: vi.fn(),
  pcSpeedTest: vi.fn(),
  pcNetCsv: vi.fn(),
  getHomeAssistant: vi.fn(),
  setHomeAssistant: vi.fn(),
  setHomeAssistantToken: vi.fn(),
  testHomeAssistant: vi.fn(),
}));

const childEffects = vi.hoisted(() => ({
  emitOnMount: false,
  hubCalls: 0,
  matterCalls: 0,
}));

vi.mock("./pcFilesApi", () => api);
vi.mock("./api", () => ({ pickFolder: api.pickFolder }));

vi.mock("./features/hub-mode/HubMode", async () => {
  const { useEffect } = await import("react");
  return {
    HubMode: ({ onNote }: { onNote: (msg: string) => void }) => {
      useEffect(() => {
        childEffects.hubCalls += 1;
        if (childEffects.emitOnMount) onNote("Hub ready");
      }, [onNote]);
      return null;
    },
  };
});
vi.mock("./features/home-matter/AddDevice", async () => {
  const { useEffect } = await import("react");
  return {
    AddDevice: ({ onNote }: { onNote: (msg: string) => void }) => {
      useEffect(() => {
        childEffects.matterCalls += 1;
        if (childEffects.emitOnMount) onNote("Matter ready");
      }, [onNote]);
      return null;
    },
  };
});

import { PcFiles } from "./PcFiles";

const FRESH: FilesHelpers = {
  downloadsTidy: false,
  modelDrop: false,
  modelsFolder: "",
  backupNudge: false,
  importantFolders: [],
  resumeCode: false,
  codeFolders: [],
  netLog: false,
  netDrops: 0,
  netByHour: Array(24).fill(0),
  netDown: false,
  netLastSpeedMbps: null,
  printAlerts: false,
  printCamera: false,
  printers: [],
};

const SWITCHES = [
  "Suggest a Downloads cleanup",
  "Offer next steps for new 3D models",
  "Remind me to back up and push",
  "Show repo status for my code folders",
  "Log internet drops",
  "Watch 3D printers on my network",
  "Let chat control Home Assistant devices",
];

const HOME_OFF = {
  enabled: false,
  baseUrl: "",
  hasToken: false,
  urlHint: "http://homeassistant.local:8123",
  note: "",
};

describe("PcFiles", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    childEffects.emitOnMount = false;
    childEffects.hubCalls = 0;
    childEffects.matterCalls = 0;
    api.getPcFiles.mockResolvedValue(FRESH);
    api.getHomeAssistant.mockResolvedValue(HOME_OFF);
    api.findPcPrinters.mockResolvedValue([]);
  });

  it("shows every switch off, as in the cabin, and none of their extras", async () => {
    render(<PcFiles />);
    for (const name of SWITCHES) {
      expect(await screen.findByRole("switch", { name })).toHaveAttribute("aria-checked", "false");
    }
    expect(screen.queryByRole("button", { name: "Review Downloads cleanup" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Include a camera snapshot" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Add printer" })).toBeNull();
  });

  it("saves a switch under its key and shows what the shell kept", async () => {
    api.setPcFilesSwitch.mockResolvedValue({ ...FRESH, netLog: true });
    render(<PcFiles />);
    await userEvent.click(await screen.findByRole("switch", { name: "Log internet drops" }));
    expect(api.setPcFilesSwitch).toHaveBeenCalledWith("netLog", true);
    expect(await screen.findByText("Saved.")).toBeVisible();
    expect(screen.getByRole("switch", { name: "Log internet drops" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("No drops logged yet.")).toBeVisible();
  });

  it("shows the shell's refusal and leaves the switch where it was", async () => {
    api.setPcFilesSwitch.mockRejectedValue("Couldn't write app.json");
    render(<PcFiles />);
    await userEvent.click(await screen.findByRole("switch", { name: "Show repo status for my code folders" }));
    expect(await screen.findByText("Couldn't write app.json")).toBeVisible();
    expect(screen.getByRole("switch", { name: "Show repo status for my code folders" })).toHaveAttribute("aria-checked", "false");
  });

  it("moves nothing until files are picked and the exact list is approved", async () => {
    api.getPcFiles.mockResolvedValue({ ...FRESH, downloadsTidy: true });
    api.pcTidyReview.mockResolvedValue([
      { name: "setup.exe", bytes: 3_000_000, size: "3 MB", kind: "Old installer", why: "Already installed" },
      { name: "a (1).zip", bytes: 2_000_000, size: "2 MB", kind: "Duplicate", why: "Same file as a.zip" },
    ]);
    api.pcTidyTrash.mockResolvedValue({ moved: 1, note: "Moved 1 file (3 MB) to the Trash." });
    render(<PcFiles />);
    await userEvent.click(await screen.findByRole("button", { name: "Review Downloads cleanup" }));
    const ask = await screen.findByRole("button", { name: "Move picked files to the Trash…" });
    expect(ask).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "setup.exe · 3 MB" }));
    await userEvent.click(ask);
    const dialog = screen.getByRole("alertdialog", { name: "Approve the list" });
    expect(within(dialog).getByText(/Move 1 file to the Trash: setup\.exe\./)).toBeVisible();
    expect(api.pcTidyTrash).not.toHaveBeenCalled();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(api.pcTidyTrash).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Move picked files to the Trash…" }));
    await userEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
    expect(api.pcTidyTrash).toHaveBeenCalledWith(["setup.exe"]);
    expect(await screen.findByText("Moved 1 file (3 MB) to the Trash.")).toBeVisible();
  });

  it("adds and removes code folders and lists where the repos stand", async () => {
    const withFolder = { ...FRESH, resumeCode: true, codeFolders: ["/code"] };
    api.getPcFiles.mockResolvedValue({ ...FRESH, resumeCode: true });
    api.setPcFolders.mockResolvedValueOnce(withFolder).mockResolvedValueOnce({ ...FRESH, resumeCode: true });
    api.pcResumeRows.mockResolvedValue([{ name: "proj", line: "1 commit not pushed", staleBranches: 2 }]);
    render(<PcFiles />);
    await userEvent.type(await screen.findByLabelText("Add to code folders"), "/code");
    await userEvent.click(screen.getByRole("button", { name: "Add folder" }));
    expect(api.setPcFolders).toHaveBeenCalledWith("codeFolders", ["/code"]);
    expect(await screen.findByRole("button", { name: "Remove /code" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Look at my repos now" }));
    expect(await screen.findByText("1 commit not pushed")).toBeVisible();
    expect(screen.getByText(/2 merged branches to tidy/)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Remove /code" }));
    expect(api.setPcFolders).toHaveBeenLastCalledWith("codeFolders", []);
  });

  it("adds a printer by address, pauses it, and keeps the camera as its own switch", async () => {
    const printer = { key: "192.168.1.50:7125", name: "voron", kind: "Moonraker", enabled: true };
    api.getPcFiles.mockResolvedValue({ ...FRESH, printAlerts: true });
    api.addPcPrinter.mockResolvedValue({ ...FRESH, printAlerts: true, printers: [printer] });
    api.setPcPrinterOn.mockResolvedValue({ ...FRESH, printAlerts: true, printers: [{ ...printer, enabled: false }] });
    api.setPcFilesSwitch.mockResolvedValue({ ...FRESH, printAlerts: true, printCamera: true, printers: [printer] });
    render(<PcFiles />);
    expect(await screen.findByRole("switch", { name: "Include a camera snapshot" })).toHaveAttribute("aria-checked", "false");
    const add = screen.getByRole("button", { name: "Add printer" });
    expect(add).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Printer address"), "192.168.1.50:7125");
    await userEvent.click(add);
    expect(api.addPcPrinter).toHaveBeenCalledWith("192.168.1.50:7125");
    await userEvent.click(await screen.findByRole("button", { name: "Watch voron" }));
    expect(api.setPcPrinterOn).toHaveBeenCalledWith("192.168.1.50:7125", false);
    expect(await screen.findByRole("button", { name: "Watch voron" })).toHaveTextContent("Paused");
    await userEvent.click(screen.getByRole("switch", { name: "Include a camera snapshot" }));
    expect(api.setPcFilesSwitch).toHaveBeenCalledWith("printCamera", true);
  });

  it("asks for an API key when the printer wants one and adds it with the key", async () => {
    const printer = { key: "192.168.1.60:5000", name: "Octo", kind: "OctoPrint", enabled: true };
    api.getPcFiles.mockResolvedValue({ ...FRESH, printAlerts: true });
    api.addPcPrinter
      .mockRejectedValueOnce("That printer needs an API key.")
      .mockRejectedValueOnce("That printer refused the API key. Check it and try again.")
      .mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [printer] });
    render(<PcFiles />);
    await userEvent.type(await screen.findByLabelText("Printer address"), "192.168.1.60:5000");
    expect(screen.queryByLabelText("Printer API key")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Add printer" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That printer needs an API key.");
    const key = screen.getByLabelText("Printer API key");
    expect(key).toHaveAttribute("type", "password");
    await userEvent.type(key, "wrong");
    await userEvent.click(screen.getByRole("button", { name: "Add printer" }));
    expect(api.addPcPrinter).toHaveBeenLastCalledWith("192.168.1.60:5000", "wrong");
    expect(await screen.findByText(/refused the API key/)).toBeVisible();
    await userEvent.clear(key);
    await userEvent.type(key, "fake-key");
    await userEvent.click(screen.getByRole("button", { name: "Add printer" }));
    expect(api.addPcPrinter).toHaveBeenLastCalledWith("192.168.1.60:5000", "fake-key");
    expect(await screen.findByRole("button", { name: "Watch Octo" })).toBeVisible();
    expect(screen.queryByLabelText("Printer API key")).toBeNull();
  });

  it("asks for an API key when a discovered printer wants one", async () => {
    const found = { name: "Octo", kind: "OctoPrint", endpoint: "192.168.1.60:5000" };
    const printer = { key: "192.168.1.60:5000", name: "Octo", kind: "OctoPrint", enabled: true };
    api.getPcFiles.mockResolvedValue({ ...FRESH, printAlerts: true });
    api.findPcPrinters.mockResolvedValueOnce([found]);
    api.addPcPrinter
      .mockRejectedValueOnce("That printer needs an API key.")
      .mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [printer] });
    render(<PcFiles />);
    await userEvent.click(await screen.findByRole("button", { name: "Find printers on my network" }));
    await userEvent.click(await screen.findByRole("button", { name: "Add Octo" }));
    await userEvent.type(await screen.findByLabelText("Printer API key"), "fake-key");
    expect(screen.getByLabelText("Printer address")).toHaveValue("192.168.1.60:5000");
    await userEvent.click(screen.getByRole("button", { name: "Add printer" }));
    expect(api.addPcPrinter).toHaveBeenLastCalledWith("192.168.1.60:5000", "fake-key");
    expect(await screen.findByRole("button", { name: "Watch Octo" })).toBeVisible();
  });

  it("shows the drops by hour, runs a speed test and exports the log", async () => {
    const byHour = Array(24).fill(0);
    byHour[7] = 3;
    api.getPcFiles.mockResolvedValue({ ...FRESH, netLog: true, netDrops: 3, netByHour: byHour });
    api.pcSpeedTest.mockResolvedValue(94.5);
    api.pcNetCsv.mockResolvedValue("/files/Reports/internet-log-2026-11-11.csv");
    render(<PcFiles />);
    expect(await screen.findByText("3 drops in the last 30 days.")).toBeVisible();
    expect(screen.getByText("Most drops: 7:00")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Test speed now" }));
    expect(await screen.findByText("Download speed: 94.5 Mbit/s.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Export CSV" }));
    expect(await screen.findByText("Saved the log to /files/Reports/internet-log-2026-11-11.csv.")).toBeVisible();
  });

  it("saves the models folder", async () => {
    api.getPcFiles.mockResolvedValue({ ...FRESH, modelDrop: true });
    api.setPcModelsFolder.mockResolvedValue({ ...FRESH, modelDrop: true, modelsFolder: "/models" });
    render(<PcFiles />);
    await userEvent.type(await screen.findByLabelText("Models folder"), "/models");
    await userEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(api.setPcModelsFolder).toHaveBeenCalledWith("/models");
  });

  it("turns on Home Assistant with consent, saves address and token, and tests", async () => {
    const on = {
      ...HOME_OFF,
      enabled: true,
      baseUrl: "http://127.0.0.1:8123",
      hasToken: true,
    };
    // Turning it on with no address saves no address; Save address saves one.
    api.setHomeAssistant.mockResolvedValueOnce({ ...HOME_OFF, enabled: true });
    api.setHomeAssistant.mockResolvedValue({ ...on, hasToken: false });
    api.setHomeAssistantToken.mockResolvedValue(on);
    api.testHomeAssistant.mockResolvedValue("Connected. Home Assistant API is reachable.");
    render(<PcFiles />);
    await userEvent.click(await screen.findByRole("switch", { name: "Let chat control Home Assistant devices" }));
    expect(api.setHomeAssistant).toHaveBeenCalledWith(true, null);
    expect(await screen.findByLabelText("Home Assistant address")).toBeVisible();
    await userEvent.type(screen.getByLabelText("Home Assistant address"), "http://127.0.0.1:8123");
    await userEvent.click(screen.getByRole("button", { name: "Save address" }));
    expect(api.setHomeAssistant).toHaveBeenCalledWith(true, "http://127.0.0.1:8123");
    await userEvent.type(screen.getByLabelText("Long-lived access token"), "sk-abcdefghijklmnopqrstuv");
    await userEvent.click(screen.getByRole("button", { name: "Save token" }));
    expect(api.setHomeAssistantToken).toHaveBeenCalledWith("sk-abcdefghijklmnopqrstuv");
    expect(await screen.findByText("A token is saved on this computer.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(api.testHomeAssistant).toHaveBeenCalled();
    expect(await screen.findByText("Connected. Home Assistant API is reachable.")).toBeVisible();
  });

  it("picks models and code folders with Browse", async () => {
    api.getPcFiles.mockResolvedValue({ ...FRESH, modelDrop: true, resumeCode: true });
    api.pickFolder.mockResolvedValueOnce("/picked/models").mockResolvedValueOnce("/picked/code");
    api.setPcModelsFolder.mockResolvedValue({ ...FRESH, modelDrop: true, resumeCode: true, modelsFolder: "/picked/models" });
    api.setPcFolders.mockResolvedValue({ ...FRESH, modelDrop: true, resumeCode: true, modelsFolder: "/picked/models", codeFolders: ["/picked/code"] });

    render(<PcFiles />);
    const browseButtons = await screen.findAllByRole("button", { name: "Browse" });
    expect(browseButtons).toHaveLength(2);

    await userEvent.click(browseButtons[0]);
    expect(api.pickFolder).toHaveBeenNthCalledWith(1, "Choose a models folder");
    expect(api.setPcModelsFolder).toHaveBeenCalledWith("/picked/models");
    expect(screen.getByLabelText("Models folder")).toHaveValue("/picked/models");

    await userEvent.click(browseButtons[1]);
    expect(api.pickFolder).toHaveBeenNthCalledWith(2, "Choose a code folder");
    expect(api.setPcFolders).toHaveBeenCalledWith("codeFolders", ["/picked/code"]);
    expect(await screen.findByRole("button", { name: "Remove /picked/code" })).toBeVisible();
  });

  it("shows an inline errorText error without saving when a PC folder path is invalid", async () => {
    api.getPcFiles.mockResolvedValue({ ...FRESH, modelDrop: true, resumeCode: true });
    render(<PcFiles />);

    await userEvent.type(await screen.findByLabelText("Models folder"), "relative/models");
    await userEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(api.setPcModelsFolder).not.toHaveBeenCalled();

    await userEvent.type(screen.getByLabelText("Add to code folders"), "./bad-code");
    await userEvent.click(screen.getByRole("button", { name: "Add folder" }));
    expect(api.setPcFolders).not.toHaveBeenCalled();

    const alerts = await screen.findAllByRole("alert");
    expect(alerts.map((a) => a.textContent)).toEqual([
      "relative/models isn't a full folder path.",
      "./bad-code isn't a full folder path.",
    ]);
  });

  it("shows Try again on initial load failure and keeps Home Assistant visible with retry on failure", async () => {
    api.getPcFiles.mockRejectedValueOnce("Couldn't read PC helpers");
    api.getPcFiles.mockResolvedValueOnce(FRESH);
    api.getHomeAssistant.mockRejectedValueOnce("Keychain locked");
    api.getHomeAssistant.mockResolvedValueOnce(HOME_OFF);
    render(<PcFiles />);

    expect(await screen.findByRole("status")).toHaveTextContent("Couldn't read PC helpers");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await screen.findByRole("switch", { name: "Log internet drops" });

    const ha = screen.getByRole("region", { name: "Home Assistant" });
    expect(await within(ha).findByRole("status")).toHaveTextContent("Keychain locked");
    await userEvent.click(within(ha).getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("switch", { name: "Let chat control Home Assistant devices" })).toBeVisible();
  });

  it("places save status near its section and catches NetLog onSaved refresh failures", async () => {
    api.getPcFiles.mockResolvedValueOnce({ ...FRESH, netLog: true });
    api.getPcFiles.mockRejectedValueOnce("Refresh failed after speed test");
    api.pcSpeedTest.mockResolvedValue(120);
    render(<PcFiles />);

    const net = await screen.findByRole("region", { name: "Internet log" });
    await userEvent.click(await within(net).findByRole("button", { name: "Test speed now" }));
    expect(await within(net).findByRole("status")).toHaveTextContent("Refresh failed after speed test");
  });

  it("discovers LAN printers with Find printers on my network and adds one with one click", async () => {
    const found = { name: "Voron 2.4", kind: "Moonraker", endpoint: "192.168.1.50:7125" };
    const saved = { key: "192.168.1.50:7125", name: "Voron 2.4", kind: "Moonraker", enabled: true };
    api.getPcFiles.mockResolvedValue({ ...FRESH, printAlerts: true });
    api.findPcPrinters.mockResolvedValueOnce([found]);
    api.addPcPrinter.mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [saved] });
    render(<PcFiles />);

    await userEvent.click(await screen.findByRole("button", { name: "Find printers on my network" }));
    const list = await screen.findByRole("list", { name: "Printers found on your network" });
    expect(within(list).getByText("Voron 2.4 (Moonraker · 192.168.1.50:7125)")).toBeVisible();
    await userEvent.click(within(list).getByRole("button", { name: "Add Voron 2.4" }));
    expect(api.addPcPrinter).toHaveBeenCalledWith("192.168.1.50:7125");
    expect(await screen.findByRole("button", { name: "Watch Voron 2.4" })).toBeVisible();
  });

  it("offers Undo to restore the exact saved entry after removing a printer or folder", async () => {
    const printer = { key: "192.168.1.50:7125", name: "Voron", kind: "Moonraker", enabled: true };
    api.getPcFiles.mockResolvedValue({ ...FRESH, printAlerts: true, printers: [printer], resumeCode: true, codeFolders: ["/repo-a"] });
    api.removePcPrinter.mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [], resumeCode: true, codeFolders: ["/repo-a"] });
    api.addPcPrinter.mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [printer], resumeCode: true, codeFolders: ["/repo-a"] });
    api.setPcFolders.mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [printer], resumeCode: true, codeFolders: [] });
    api.setPcFolders.mockResolvedValueOnce({ ...FRESH, printAlerts: true, printers: [printer], resumeCode: true, codeFolders: ["/repo-a"] });

    render(<PcFiles />);
    const printersSection = await screen.findByRole("region", { name: "3D printers" });
    await userEvent.click(await within(printersSection).findByRole("button", { name: "Remove Voron" }));
    expect(api.removePcPrinter).toHaveBeenCalledWith("192.168.1.50:7125");
    await userEvent.click(await within(printersSection).findByRole("button", { name: "Undo" }));
    expect(api.addPcPrinter).toHaveBeenCalledWith("192.168.1.50:7125");
    expect(await within(printersSection).findByRole("button", { name: "Watch Voron" })).toBeVisible();

    const codeSection = screen.getByRole("region", { name: "Code reminders" });
    await userEvent.click(within(codeSection).getByRole("button", { name: "Remove /repo-a" }));
    expect(api.setPcFolders).toHaveBeenLastCalledWith("codeFolders", []);
    await userEvent.click(await within(codeSection).findByRole("button", { name: "Undo" }));
    expect(api.setPcFolders).toHaveBeenLastCalledWith("codeFolders", ["/repo-a"]);
  });

  it("prevents duplicate requests on rapid double-clicks of toggles and Move to Trash", async () => {
    let resolveSwitch: (v: FilesHelpers) => void = () => {};
    let resolveTrash: (v: { moved: number; note: string }) => void = () => {};
    api.getPcFiles.mockResolvedValue({ ...FRESH, downloadsTidy: true });
    api.setPcFilesSwitch.mockImplementationOnce(() => new Promise((res) => (resolveSwitch = res)));
    api.pcTidyReview.mockResolvedValue([
      { name: "setup.exe", bytes: 3_000_000, size: "3 MB", kind: "Old installer", why: "Already installed" },
    ]);
    api.pcTidyTrash.mockImplementationOnce(() => new Promise((res) => (resolveTrash = res)));

    render(<PcFiles />);
    await userEvent.dblClick(await screen.findByRole("switch", { name: "Log internet drops" }));
    expect(api.setPcFilesSwitch).toHaveBeenCalledTimes(1);
    resolveSwitch({ ...FRESH, downloadsTidy: true, netLog: true });
    await screen.findByText("No drops logged yet.");

    await userEvent.click(screen.getByRole("button", { name: "Review Downloads cleanup" }));
    await userEvent.click(await screen.findByRole("button", { name: "setup.exe · 3 MB" }));
    await userEvent.click(screen.getByRole("button", { name: "Move picked files to the Trash…" }));
    await userEvent.dblClick(screen.getByRole("button", { name: "Move to Trash" }));
    expect(api.pcTidyTrash).toHaveBeenCalledTimes(1);
    resolveTrash({ moved: 1, note: "Moved 1 file (3 MB) to the Trash." });
    expect(await screen.findByText("Moved 1 file (3 MB) to the Trash.")).toBeVisible();
  });

  it("keeps HubMode and AddDevice note callbacks referentially stable across re-renders", async () => {
    childEffects.emitOnMount = true;
    api.setPcFilesSwitch.mockResolvedValue({ ...FRESH, netLog: true });
    render(<PcFiles />);
    expect(await screen.findByText("Hub ready")).toBeVisible();
    expect(screen.getByText("Matter ready")).toBeVisible();
    await userEvent.click(screen.getByRole("switch", { name: "Log internet drops" }));
    expect(await screen.findByText("Saved.")).toBeVisible();
    expect(childEffects.hubCalls).toBe(1);
    expect(childEffects.matterCalls).toBe(1);
  });
});
