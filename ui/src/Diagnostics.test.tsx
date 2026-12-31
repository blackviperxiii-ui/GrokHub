import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatRow, DiagnosticsPage, DiagnosticsPreview, DiagnosticsSaved } from "./api";

const api = vi.hoisted(() => ({
  getDiagnostics: vi.fn<() => Promise<DiagnosticsPage>>(),
  setDiagnostics: vi.fn<(mode: boolean, logs: boolean) => Promise<DiagnosticsPage>>(),
  diagnosticsPreview: vi.fn<(chat: string | null) => Promise<DiagnosticsPreview>>(),
  diagnosticsSave: vi.fn<() => Promise<DiagnosticsSaved>>(),
  revealSaved: vi.fn<(token: string) => Promise<void>>(),
  listChats: vi.fn<() => Promise<ChatRow[]>>(),
}));

vi.mock("./api", () => api);

import { Diagnostics, DIAGNOSTICS_NOTE, NO_CHAT, NO_CHAT_NOTE } from "./Diagnostics";

const LINES = ["Per turn: user text and final reply (secrets redacted)", "Nothing leaves this machine unless you copy or share the file"];
const off: DiagnosticsPage = { mode: false, includeLogs: false, preview: LINES };
const on: DiagnosticsPage = { mode: true, includeLogs: false, preview: LINES };
const SUMMARY = "Redacted: 2 keys, 1 email, 0 phones, 1 home path";
const shown: DiagnosticsPreview = {
  summary: SUMMARY,
  markdown: "# Diagnostics\nuser: my key is [redacted]",
  turns: 1,
};

describe("Diagnostics", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.listChats.mockResolvedValue([{ id: "shell-1", title: "Plan the trip", created: 1, updated: 2 }]);
  });

  it("is off by default and shows only the switch and its note", async () => {
    api.getDiagnostics.mockResolvedValue(off);
    render(<Diagnostics />);
    expect(await screen.findByText(DIAGNOSTICS_NOTE)).toBeVisible();
    expect(screen.getByRole("switch", { name: "Diagnostics mode" })).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByRole("button", { name: "Make a bundle" })).not.toBeInTheDocument();
  });

  it("turning it on lists what a bundle holds and keeps chat text out until a chat is picked", async () => {
    api.getDiagnostics.mockResolvedValue(off);
    api.setDiagnostics.mockResolvedValue(on);
    render(<Diagnostics />);
    await userEvent.click(await screen.findByRole("switch", { name: "Diagnostics mode" }));
    expect(api.setDiagnostics).toHaveBeenCalledWith(true, false);
    expect(await screen.findByText(LINES[0])).toBeVisible();
    expect(screen.getByRole("combobox", { name: "Chat to include" })).toHaveValue("");
    expect(screen.getByRole("option", { name: NO_CHAT })).toBeInTheDocument();
    expect(screen.getByText(NO_CHAT_NOTE)).toBeVisible();
  });

  it("the logs switch saves with the mode kept", async () => {
    api.getDiagnostics.mockResolvedValue(on);
    api.setDiagnostics.mockResolvedValue({ ...on, includeLogs: true });
    render(<Diagnostics />);
    await userEvent.click(await screen.findByRole("switch", { name: "Include recent app logs" }));
    expect(api.setDiagnostics).toHaveBeenCalledWith(true, true);
    expect(await screen.findByRole("switch", { name: "Include recent app logs" })).toHaveAttribute("aria-checked", "true");
  });

  it("one click previews the bundle for no chat, and Save writes it and offers Show in folder", async () => {
    api.getDiagnostics.mockResolvedValue(on);
    api.diagnosticsPreview.mockResolvedValue(shown);
    api.diagnosticsSave.mockResolvedValue({
      token: "saved-1",
      path: "/x/a.zip",
      status: "Saved a.zip to Diagnostics",
    });
    api.revealSaved.mockResolvedValue(undefined);
    render(<Diagnostics />);
    await userEvent.click(await screen.findByRole("button", { name: "Make a bundle" }));
    expect(api.diagnosticsPreview).toHaveBeenCalledWith(null);
    expect(await screen.findByText(SUMMARY)).toBeVisible();
    expect(screen.getByText(/my key is \[redacted\]/)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Saved a.zip to Diagnostics")).toBeVisible();
    expect(screen.queryByLabelText("Diagnostics preview")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show in folder" }));
    expect(api.revealSaved).toHaveBeenCalledWith("saved-1");
  });

  it("a picked chat goes to the preview, and Copy summary copies the cabin's line", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    api.getDiagnostics.mockResolvedValue(on);
    api.diagnosticsPreview.mockResolvedValue(shown);
    render(<Diagnostics />);
    await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Chat to include" }), "shell-1");
    await userEvent.click(screen.getByRole("button", { name: "Make a bundle" }));
    expect(api.diagnosticsPreview).toHaveBeenCalledWith("shell-1");
    await userEvent.click(await screen.findByRole("button", { name: "Copy summary" }));
    expect(writeText).toHaveBeenCalledWith(SUMMARY);
    expect(await screen.findByText("Summary copied")).toBeVisible();
  });

  it("Cancel drops the preview and writes nothing; a failed build says why", async () => {
    api.getDiagnostics.mockResolvedValue(on);
    api.diagnosticsPreview.mockResolvedValueOnce(shown).mockRejectedValueOnce("No turns to export");
    render(<Diagnostics />);
    await userEvent.click(await screen.findByRole("button", { name: "Make a bundle" }));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(api.diagnosticsSave).not.toHaveBeenCalled();
    expect(screen.queryByLabelText("Diagnostics preview")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Make a bundle" }));
    expect(await screen.findByText("No turns to export")).toBeVisible();
  });

  it("announces loading before diagnostics arrive and error if loading fails", async () => {
    api.getDiagnostics.mockReturnValue(new Promise(() => {}));
    const { unmount } = render(<Diagnostics />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading diagnostics…");
    unmount();

    api.getDiagnostics.mockRejectedValue("Diagnostics unavailable");
    render(<Diagnostics />);
    const err = await screen.findByText("Diagnostics unavailable");
    expect(err).toHaveAttribute("role", "status");
    expect(err).toHaveClass("status--error");
  });

  it("disables both toggles while a change is saving so concurrent clicks cannot race", async () => {
    let resolveToggle!: (page: DiagnosticsPage) => void;
    api.getDiagnostics.mockResolvedValue(on);
    api.setDiagnostics.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveToggle = resolve;
        }),
    );
    render(<Diagnostics />);
    const modeSwitch = await screen.findByRole("switch", { name: "Diagnostics mode" });
    const logsSwitch = screen.getByRole("switch", { name: "Include recent app logs" });

    await userEvent.click(logsSwitch);
    expect(modeSwitch).toBeDisabled();
    expect(logsSwitch).toBeDisabled();
    await userEvent.click(modeSwitch);
    expect(api.setDiagnostics).toHaveBeenCalledTimes(1);

    resolveToggle({ ...on, includeLogs: true });
    expect(await screen.findByRole("switch", { name: "Include recent app logs" })).not.toBeDisabled();
    expect(modeSwitch).not.toBeDisabled();
  });

  it("reports revealSaved errors cleanly via status", async () => {
    api.getDiagnostics.mockResolvedValue(on);
    api.diagnosticsPreview.mockResolvedValue(shown);
    api.diagnosticsSave.mockResolvedValue({
      token: "saved-1",
      path: "/x/a.zip",
      status: "Saved a.zip to Diagnostics",
    });
    api.revealSaved.mockRejectedValueOnce(new Error("File manager unavailable"));
    render(<Diagnostics />);
    await userEvent.click(await screen.findByRole("button", { name: "Make a bundle" }));
    await userEvent.click(await screen.findByRole("button", { name: "Save" }));
    await userEvent.click(await screen.findByRole("button", { name: "Show in folder" }));
    const err = await screen.findByText("File manager unavailable");
    expect(err).toHaveAttribute("role", "status");
    expect(err).toHaveClass("status--error");
  });

  it("shows Try again when initial load fails and reloads cleanly", async () => {
    api.getDiagnostics
      .mockRejectedValueOnce("Diagnostics unavailable")
      .mockResolvedValueOnce(off);
    render(<Diagnostics />);
    const err = await screen.findByText("Diagnostics unavailable");
    expect(err).toHaveAttribute("role", "status");
    expect(err).toHaveClass("status--error");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(DIAGNOSTICS_NOTE)).toBeVisible();
    expect(api.getDiagnostics).toHaveBeenCalledTimes(2);
  });

  it("ignores late getDiagnostics and listChats settlement after unmount", async () => {
    let resolveDiag!: (p: DiagnosticsPage) => void;
    let resolveChats!: (rows: ChatRow[]) => void;
    api.getDiagnostics.mockReturnValueOnce(new Promise((res) => { resolveDiag = res; }));
    api.listChats.mockReturnValueOnce(new Promise((res) => { resolveChats = res; }));
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const { unmount } = render(<Diagnostics />);
      unmount();
      resolveDiag(on);
      resolveChats([{ id: "shell-1", title: "Late chat", created: 1, updated: 2 }]);
      await Promise.resolve();
      await Promise.resolve();
      expect(errSpy).not.toHaveBeenCalled();
    } finally {
      errSpy.mockRestore();
    }
  });

  it("clears an open preview and Show in folder token when Chat to include changes", async () => {
    api.getDiagnostics.mockResolvedValue(on);
    api.diagnosticsPreview.mockResolvedValue(shown);
    api.diagnosticsSave.mockResolvedValue({
      token: "saved-1",
      path: "/x/a.zip",
      status: "Saved a.zip to Diagnostics",
    });
    render(<Diagnostics />);
    const select = await screen.findByRole("combobox", { name: "Chat to include" });

    // Open preview, then change chat -> preview clears
    await userEvent.click(screen.getByRole("button", { name: "Make a bundle" }));
    expect(await screen.findByLabelText("Diagnostics preview")).toBeVisible();
    await userEvent.selectOptions(select, "shell-1");
    expect(screen.queryByLabelText("Diagnostics preview")).not.toBeInTheDocument();

    // Save bundle, then change chat -> Show in folder clears
    await userEvent.click(screen.getByRole("button", { name: "Make a bundle" }));
    await userEvent.click(await screen.findByRole("button", { name: "Save" }));
    expect(await screen.findByRole("button", { name: "Show in folder" })).toBeVisible();
    await userEvent.selectOptions(select, "");
    expect(screen.queryByRole("button", { name: "Show in folder" })).not.toBeInTheDocument();
  });

  it("shows Quick Chips empty state when there is not enough data yet", async () => {
    api.getDiagnostics.mockResolvedValue({
      ...off,
      chipHealth: { hasData: false, metrics: [], lines: ["Quick chips: nothing logged yet."] },
    });
    render(<Diagnostics />);
    const section = await screen.findByRole("region", { name: "Quick Chips" });
    expect(section).toBeVisible();
    expect(section).toHaveTextContent("Not enough chip data yet.");
    expect(section.querySelectorAll("button, input, select, [role='switch']")).toHaveLength(0);
  });

  it("shows read-only Quick Chips holdout metrics even when Diagnostics mode is off", async () => {
    api.getDiagnostics.mockResolvedValue({
      ...off,
      chipHealth: {
        hasData: true,
        metrics: [
          { label: "Rows shown", value: "24" },
          { label: "Held back (5% holdout)", value: "2" },
          { label: "Picked rate", value: "38%" },
          { label: "Hidden rate", value: "4%" },
          { label: "Next step (with chips)", value: "4.0 s" },
          { label: "Next step (without chips)", value: "9.0 s" },
          { label: "Top sources", value: "reply 60%, pred 30%" },
        ],
        lines: ["Quick chips: 24 rows shown, 2 held back to compare."],
      },
    });
    render(<Diagnostics />);
    const section = await screen.findByRole("region", { name: "Quick Chips" });
    expect(section).toBeVisible();
    expect(section).toHaveTextContent("Rows shown");
    expect(section).toHaveTextContent("24");
    expect(section).toHaveTextContent("Held back (5% holdout)");
    expect(section).toHaveTextContent("Next step (with chips)");
    expect(section).toHaveTextContent("4.0 s");
    expect(section).toHaveTextContent("Next step (without chips)");
    expect(section).toHaveTextContent("9.0 s");
    expect(section).toHaveTextContent("reply 60%, pred 30%");
    expect(section.querySelectorAll("button, input, select, [role='switch']")).toHaveLength(0);
  });
});
