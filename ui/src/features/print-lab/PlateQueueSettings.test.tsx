import { fireEvent, render, screen, waitFor } from "@testing-library/react";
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

  it("enables with a default 30 °C threshold once and saves user input without popups", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueSetCooldownPrefs)
      .mockResolvedValueOnce({ enabled: true, thresholdC: 30 })
      .mockResolvedValueOnce({ enabled: true, thresholdC: 28 });

    render(<PlateQueueSettings />);
    const toggle = await screen.findByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByLabelText("Bed cool-down temperature (°C)")).toBeNull();

    await user.click(toggle);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledTimes(1);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
      enabled: true,
      thresholdC: 30,
    });

    const input = await screen.findByLabelText("Bed cool-down temperature (°C)");
    expect(input).toHaveValue(30);
    await user.clear(input);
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

  it("preserves an existing saved threshold when enabling", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueGetCooldownPrefs).mockResolvedValue({
      enabled: false,
      thresholdC: 45,
    });
    vi.mocked(queueApi.queueSetCooldownPrefs).mockResolvedValueOnce({
      enabled: true,
      thresholdC: 45,
    });

    render(<PlateQueueSettings />);
    const toggle = await screen.findByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    await user.click(toggle);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledTimes(1);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
      enabled: true,
      thresholdC: 45,
    });
    expect(await screen.findByLabelText("Bed cool-down temperature (°C)")).toHaveValue(45);
  });

  it("keeps the previous state and shows an error when enabling fails", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueSetCooldownPrefs).mockRejectedValueOnce(new Error("Disk full"));

    render(<PlateQueueSettings />);
    const toggle = await screen.findByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    await user.click(toggle);

    expect(await screen.findByRole("alert")).toHaveTextContent("Disk full");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByLabelText("Bed cool-down temperature (°C)")).toBeNull();
  });

  it("validates cool-down temperature bounds before saving", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueGetCooldownPrefs).mockResolvedValue({
      enabled: true,
      thresholdC: 30,
    });

    render(<PlateQueueSettings />);
    const input = await screen.findByLabelText("Bed cool-down temperature (°C)");
    await user.clear(input);
    await user.type(input, "5");
    fireEvent.submit(input.closest("form")!);

    expect(await screen.findByRole("alert")).toHaveTextContent("between 10 and 100 °C");
    expect(queueApi.queueSetCooldownPrefs).not.toHaveBeenCalled();
  });
});
