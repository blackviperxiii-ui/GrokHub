import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { vstackLastSyncLine, vstackStatusLine, VstackSyncBar } from "./VstackSync";

const api = vi.hoisted(() => ({
  vstackSyncStatus: vi.fn(),
  vstackSyncNow: vi.fn(),
}));

vi.mock("./api", () => api);

const BUNDLED = {
  repo: "https://github.com/blackviperxiii-ui/vstack",
  source: "bundled" as const,
  version: "v1.4.0",
  tag: "v1.4.0",
  commit: "11cca98b4a55da3118f51e749ac62faefbc21b3b",
  lastSyncMs: null as number | null,
  lastCheckMs: null as number | null,
  lastError: null as string | null,
  skillCount: 58,
};

describe("VstackSyncBar", () => {
  beforeEach(() => {
    api.vstackSyncStatus.mockReset();
    api.vstackSyncNow.mockReset();
  });

  it("renders status summary and Last sync fallback, then updates after Sync now", async () => {
    const syncedAt = 1_700_000_000_000;
    const synced = {
      ...BUNDLED,
      source: "synced" as const,
      version: "1.4.1",
      tag: "v1.4.1",
      commit: "22cca98b4a55da3118f51e749ac62faefbc21b3b",
      lastSyncMs: syncedAt,
      skillCount: 59,
    };
    api.vstackSyncStatus.mockResolvedValue(BUNDLED);
    api.vstackSyncNow.mockResolvedValue(synced);
    const onSynced = vi.fn();

    render(<VstackSyncBar onSynced={onSynced} />);

    expect(await screen.findByText(vstackStatusLine(BUNDLED))).toBeInTheDocument();
    expect(screen.getByText("Last sync: Never synced (offline fallback ready)")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Sync now" }));

    expect(api.vstackSyncNow).toHaveBeenCalledTimes(1);
    expect(onSynced).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.getByText(vstackStatusLine(synced))).toBeInTheDocument());
    expect(screen.getByText(vstackLastSyncLine(synced))).toBeInTheDocument();
  });

  it("shows status.lastError and surfaces sync failures via status note", async () => {
    api.vstackSyncStatus.mockResolvedValue({ ...BUNDLED, lastError: "upstream offline" });
    api.vstackSyncNow.mockRejectedValue(new Error("network unreachable"));
    const onSynced = vi.fn();

    render(<VstackSyncBar onSynced={onSynced} />);

    expect(await screen.findByRole("status")).toHaveTextContent("upstream offline");

    await userEvent.click(screen.getByRole("button", { name: "Sync now" }));

    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("network unreachable"));
    expect(onSynced).not.toHaveBeenCalled();
  });
});
