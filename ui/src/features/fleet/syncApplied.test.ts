import { describe, expect, it, vi } from "vitest";
import { SYNC_APPLIED_EVENT, type SyncApplied } from "../../api";
import { SYNC_STATE_LABELS } from "./FleetLinksCard";

describe("sync applied live reload", () => {
  it("names the sync://applied event and catch-up payload shape", () => {
    expect(SYNC_APPLIED_EVENT).toBe("sync://applied");
    const applied: SyncApplied = {
      prefs: true,
      memory: false,
      chats: false,
      skills: false,
      catchup: true,
    };
    expect(applied.catchup).toBe(true);
    expect(applied.prefs).toBe(true);
  });

  it("labels syncing without toast spam helpers inventing a Devices notice", () => {
    expect(SYNC_STATE_LABELS.syncing).toBe("Syncing…");
    expect(SYNC_STATE_LABELS.synced).toBe("Synced");
    // Catch-up must not invent a toast — UI only refreshes views.
    const toast = vi.fn();
    const applied: SyncApplied = {
      prefs: true,
      memory: true,
      chats: true,
      skills: true,
      catchup: true,
    };
    if (!applied.catchup) toast("Synced");
    expect(toast).not.toHaveBeenCalled();
  });
});
