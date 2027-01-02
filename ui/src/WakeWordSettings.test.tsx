import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PersonalityPage, Preset, WakeWordPage } from "./api";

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
  available: true,
  defaultPhrases: ["hey loadout", "hey grok"],
  defaultStop: ["stop listening", "that's enough", "cancel"],
  privacy:
    "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud.",
});

const preset = (id: string, name: string): Preset => ({
  id,
  name,
  description: "",
  sample: "",
  toneRules: "",
  emoji: "none",
  verbosity: "normal",
  explicit: false,
  custom: false,
});

const personalities = (): PersonalityPage => ({
  presets: [preset("neutral", "Neutral"), preset("nyx", "Nyx"), preset("pirate", "Pirate")],
  current: "neutral",
  problems: [],
  explicit: false,
  ageCheck: false,
  heat: "clean",
  dynamicChat: false,
});

const api = vi.hoisted(() => ({
  getPersonalities: vi.fn<() => Promise<PersonalityPage>>(),
  getWakeWord: vi.fn<() => Promise<WakeWordPage>>(),
  wakeWordAct: vi.fn<(act: unknown) => Promise<WakeWordPage>>(),
}));

vi.mock("./api", () => api);

import { WakeWordSettings } from "./WakeWordSettings";

describe("WakeWordSettings", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getWakeWord.mockResolvedValue(basePage());
    api.getPersonalities.mockResolvedValue(personalities());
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
          page.phase = "armed";
          page.listeningActive = true;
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
    expect(screen.queryByRole("combobox", { name: /model/i })).toBeNull();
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

  it("shows waiting after restart when listening was left on", async () => {
    api.getWakeWord.mockResolvedValue({
      ...basePage(),
      micConsent: true,
      enabled: true,
      phase: "armed",
      listeningActive: true,
    });
    render(<WakeWordSettings />);
    expect(await screen.findByText(/^Status: Waiting for the wake phrase/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Stop arming" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Arm listening" })).toBeNull();
  });

  it("arms in the same step as turning Listen for wake phrases on", async () => {
    api.getWakeWord.mockResolvedValue({ ...basePage(), micConsent: true });
    const user = userEvent.setup();
    render(<WakeWordSettings />);
    await user.click(await screen.findByRole("button", { name: "Listen for wake phrases" }));
    expect(api.wakeWordAct).toHaveBeenCalledWith({ kind: "setEnabled", on: true });
    expect(await screen.findByText(/^Status: Waiting for the wake phrase/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Stop arming" })).toBeInTheDocument();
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
    await user.click(screen.getByLabelText("Wake phrases"));
    expect(api.wakeWordAct).toHaveBeenCalledTimes(0);
  });

  it("shows a single Nyx wake voice and never fetches or saves legacy profiles", async () => {
    api.getWakeWord.mockResolvedValue({
      ...basePage(), phrases: ["hey nyx"], routes: [{ phrase: "hey nyx", profileId: "retired" }],
      defaultProfile: "retired",
    });
    render(<WakeWordSettings />);
    expect(await screen.findByLabelText("Wake phrases")).toHaveValue("hey nyx");
    expect(screen.getByText("Every configured wake phrase starts a chat with Nyx.")).toBeVisible();
    expect(screen.queryByRole("list", { name: "Wake phrase personalities" })).toBeNull();
    expect(screen.queryByLabelText("Default wake profile")).toBeNull();
    expect(screen.queryByRole("button", { name: "Add route" })).toBeNull();
    expect(api.getPersonalities).not.toHaveBeenCalled();
    expect(api.wakeWordAct).not.toHaveBeenCalled();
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

  it.each([
    ["off", "Status: Off"],
    ["armed", "Status: Waiting for the wake phrase"],
    ["in_turn", "Status: Listening to you"],
  ])("shows phase %s as %s", async (phase, label) => {
    api.getWakeWord.mockResolvedValue({ ...basePage(), phase, listeningActive: true });
    render(<WakeWordSettings />);
    const status = await screen.findByText(new RegExp(`^${label}`));
    expect(status.textContent).toBe(
      `${label} · mic on, sound is held briefly in memory on this computer and never saved`,
    );
    expect(document.body.textContent).not.toMatch(/pre-roll|armed|in_turn|Phase:/);
  });

  it("offers nothing when no wake detector is installed", async () => {
    api.getWakeWord.mockResolvedValue({
      ...basePage(),
      micConsent: true,
      enabled: true,
      phase: "armed",
      available: false,
    });
    const { container } = render(<WakeWordSettings />);
    await act(async () => {});
    expect(api.getWakeWord).toHaveBeenCalled();
    expect(screen.queryByText(/starts a chat/)).toBeNull();
    expect(container).toBeEmptyDOMElement();
  });
});
