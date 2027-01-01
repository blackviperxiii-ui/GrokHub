import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as queueApi from "./plateQueueApi";
import { PlateQueueSettings } from "./PlateQueueSettings";

vi.mock("./plateQueueApi", () => ({
  queueGetCooldownPrefs: vi.fn(),
  queueSetCooldownPrefs: vi.fn(),
}));

describe("PlateQueueSettings", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(queueApi.queueGetCooldownPrefs).mockResolvedValue({
      enabled: false,
      thresholdC: null,
    });
  });

  it("starts off with no default temperature threshold and saves user input without popups", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueSetCooldownPrefs)
      .mockResolvedValueOnce({ enabled: true, thresholdC: null })
      .mockResolvedValueOnce({ enabled: true, thresholdC: 28 });

    render(<PlateQueueSettings />);
    const toggle = await screen.findByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByLabelText("Bed cool-down temperature (°C)")).toBeNull();

    await user.click(toggle);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
      enabled: true,
      thresholdC: null,
    });

    const input = await screen.findByLabelText("Bed cool-down temperature (°C)");
    expect(input).toHaveValue(null);
    await user.type(input, "28");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(queueApi.queueSetCooldownPrefs).toHaveBeenLastCalledWith({
        enabled: true,
        thresholdC: 28,
      }),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
