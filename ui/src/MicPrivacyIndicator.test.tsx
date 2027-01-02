import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { WakeWordPage } from "./api";
import { MicPrivacyIndicator } from "./MicPrivacyIndicator";

const basePage = (overrides: Partial<WakeWordPage> = {}): WakeWordPage => ({
  micConsent: true,
  enabled: true,
  phrases: [],
  stopPhrases: [],
  routes: [],
  defaultProfile: "",
  phase: "off",
  voiceBusy: false,
  allowInGames: false,
  gameMuted: false,
  listeningActive: false,
  available: true,
  defaultPhrases: ["hey loadout", "hey grok"],
  defaultStop: ["stop listening", "that's enough", "cancel"],
  privacy:
    "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud.",
  ...overrides,
});

describe("MicPrivacyIndicator", () => {
  it("stays hidden when wake listening is off", async () => {
    const poll = vi.fn().mockResolvedValue(basePage({ phase: "off" }));
    const { container } = render(<MicPrivacyIndicator poll={poll} />);
    await act(async () => {});
    expect(poll).toHaveBeenCalled();
    expect(container).toBeEmptyDOMElement();
  });

  it("stays hidden when no wake detector is installed", async () => {
    const poll = vi.fn().mockResolvedValue(basePage({ phase: "armed", available: false }));
    const { container } = render(<MicPrivacyIndicator poll={poll} />);
    await act(async () => {});
    expect(poll).toHaveBeenCalled();
    expect(container).toBeEmptyDOMElement();
  });

  it("shows local listening status when armed and turns off cleanly on click", async () => {
    const armed = basePage({ phase: "armed", listeningActive: true });
    const off = basePage({ phase: "off", listeningActive: false });
    let state = armed;
    const poll = vi.fn(async () => state);
    const disarm = vi.fn(async () => {
      state = off;
      return off;
    });
    const onOpenSettings = vi.fn();

    render(<MicPrivacyIndicator poll={poll} disarm={disarm} onOpenSettings={onOpenSettings} />);

    const badge = await screen.findByRole("button", {
      name: /Mic listening locally\. Open wake word settings/,
    });
    expect(badge).toBeVisible();
    await userEvent.click(badge);
    expect(onOpenSettings).toHaveBeenCalledTimes(1);

    await userEvent.click(screen.getByRole("button", { name: "Off" }));
    expect(disarm).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("shows active in-turn state when hands-free turn is running", async () => {
    const inTurn = basePage({ phase: "in_turn", listeningActive: true });
    const poll = vi.fn().mockResolvedValue(inTurn);
    render(<MicPrivacyIndicator poll={poll} />);
    expect(await screen.findByText("Mic: in turn (local)")).toBeVisible();
  });
});
