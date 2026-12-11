import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { WakeWordPage } from "./api";

const basePage = (): WakeWordPage => ({
  micConsent: false,
  enabled: false,
  phrases: [],
  stopPhrases: [],
  routes: [],
  defaultProfile: "",
  phase: "off",
  voiceBusy: false,
  allowInGames: false,
  gameMuted: false,
  listeningActive: false,
  defaultPhrases: ["hey loadout", "hey grok"],
  defaultStop: ["stop listening", "that's enough", "cancel"],
  privacy:
    "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud.",
});

const api = vi.hoisted(() => ({
  getWakeWord: vi.fn<() => Promise<WakeWordPage>>(),
  wakeWordAct: vi.fn<(act: unknown) => Promise<WakeWordPage>>(),
}));

vi.mock("./api", () => api);

import { WakeWordSettings } from "./WakeWordSettings";

describe("WakeWordSettings", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getWakeWord.mockResolvedValue(basePage());
    api.wakeWordAct.mockImplementation(async (act) => {
      const page = basePage();
      if (act && typeof act === "object" && "kind" in act) {
        const a = act as { kind: string; on?: boolean };
        if (a.kind === "setMicConsent" && a.on) {
          page.micConsent = true;
        }
        if (a.kind === "setEnabled" && a.on) {
          page.micConsent = true;
          page.enabled = true;
        }
        if (a.kind === "setAllowInGames") {
          page.micConsent = true;
          page.allowInGames = Boolean(a.on);
        }
        if (a.kind === "arm") {
          page.micConsent = true;
          page.enabled = true;
          page.phase = "armed";
          page.listeningActive = true;
        }
      }
      return page;
    });
  });

  it("shows privacy copy and opt-in mic before listen", async () => {
    render(<WakeWordSettings />);
    expect(
      await screen.findByText(/Wake listening stays on this computer/),
    ).toBeInTheDocument();
    const mic = screen.getByRole("button", { name: "Allow mic for wake word" });
    expect(mic).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Listen for wake phrases" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Allow in games" })).toBeDisabled();
    expect(screen.queryByRole("combobox")).toBeNull();
  });

  it("allows mic then enables listen without a model picker", async () => {
    render(<WakeWordSettings />);
    await screen.findByRole("button", { name: "Allow mic for wake word" });
    await userEvent.click(screen.getByRole("button", { name: "Allow mic for wake word" }));
    expect(api.wakeWordAct).toHaveBeenCalledWith({ kind: "setMicConsent", on: true });
    const gamesToggle = screen.getByRole("button", { name: "Allow in games" });
    await waitFor(() => expect(gamesToggle).toBeEnabled());
    await userEvent.click(gamesToggle);
    expect(api.wakeWordAct).toHaveBeenCalledWith({ kind: "setAllowInGames", on: true });
  });

  function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((r) => {
      resolve = r;
    });
    return { promise, resolve };
  }

  it("keeps typing in Stop phrases while the Wake phrases save is pending", async () => {
    const pending = deferred<WakeWordPage>();
    api.wakeWordAct.mockImplementationOnce(() => pending.promise);
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.click(await screen.findByLabelText("Wake phrases"));
    await user.keyboard("hey nyx");
    await user.tab();
    expect(api.wakeWordAct).toHaveBeenCalledTimes(1);
    expect(api.wakeWordAct).toHaveBeenCalledWith({ kind: "setPhrases", phrases: ["hey nyx"] });
    await user.keyboard("halt now");
    pending.resolve({ ...basePage(), phrases: ["hey nyx"] });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(screen.getByLabelText("Stop phrases")).toHaveValue("halt now");
    expect(screen.getByLabelText("Wake phrases")).toHaveValue("hey nyx");
  });

  it("sends nothing when a field is left unchanged", async () => {
    api.getWakeWord.mockResolvedValue({
      ...basePage(),
      phrases: ["hey nyx"],
      routes: [{ phrase: "hey cabin", profileId: "nyx" }],
      defaultProfile: "neutral",
    });
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.click(await screen.findByLabelText("Wake phrases"));
    await user.click(screen.getByLabelText("Stop phrases"));
    await user.click(screen.getByLabelText("Wake profile routes"));
    await user.click(screen.getByLabelText("Default wake profile"));
    await user.click(screen.getByLabelText("Wake phrases"));
    expect(api.wakeWordAct).toHaveBeenCalledTimes(0);
  });

  it("names route lines it skipped", async () => {
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.click(await screen.findByLabelText("Wake profile routes"));
    await user.keyboard("hey cabin=nyx{Enter}just words");
    await user.tab();
    expect(api.wakeWordAct).toHaveBeenCalledWith({
      kind: "setRoutes",
      routes: [{ phrase: "hey cabin", profileId: "nyx" }],
    });
    expect(screen.getByText("Skipped (use phrase=personality): just words")).toBeInTheDocument();
  });

  it("shows Try again when the first load fails and reloads on press", async () => {
    api.getWakeWord.mockRejectedValueOnce(new Error("backend down"));
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't load wake word settings.");
    await user.click(retry);
    expect(api.getWakeWord).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("button", { name: "Allow mic for wake word" })).toBeEnabled();
  });

  it("sends one request when a wake button is double-clicked", async () => {
    const pending = deferred<WakeWordPage>();
    api.wakeWordAct.mockImplementationOnce(() => pending.promise);
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.dblClick(await screen.findByRole("button", { name: "Allow mic for wake word" }));
    expect(api.wakeWordAct).toHaveBeenCalledTimes(1);
    pending.resolve({ ...basePage(), micConsent: true });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(api.wakeWordAct).toHaveBeenCalledTimes(1);
  });

  it("sends a second field save only after the first one answers", async () => {
    const pending = deferred<WakeWordPage>();
    api.wakeWordAct.mockImplementationOnce(() => pending.promise);
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.click(await screen.findByLabelText("Wake phrases"));
    await user.keyboard("hey nyx");
    await user.tab();
    await user.keyboard("halt now");
    await user.tab();
    expect(api.wakeWordAct).toHaveBeenCalledTimes(1);
    pending.resolve({ ...basePage(), phrases: ["hey nyx"] });
    await waitFor(() => expect(api.wakeWordAct).toHaveBeenCalledTimes(2));
    expect(api.wakeWordAct).toHaveBeenNthCalledWith(2, {
      kind: "setStopPhrases",
      phrases: ["halt now"],
    });
  });
});
