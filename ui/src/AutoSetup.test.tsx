import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Act, AutoReply } from "./autoSetupApi";

const mock = vi.hoisted(() => ({
  autoSetup: vi.fn<(act: Act) => Promise<AutoReply | null>>(),
}));
vi.mock("./autoSetupApi", () => ({ autoSetup: mock.autoSetup, TEXT_STEPS: [100, 115, 130, 150] }));

import { AutoNote, AutoSetupPage, CHAT_OBJECTIVES_NOTE, FirstRun, LookRows } from "./AutoSetup";

const BASE: AutoReply = {
  firstRun: true,
  textSize: 100,
  reduceMotion: false,
  chatObjectives: false,
  theme: "system",
  question: null,
  summary: false,
  made: [],
  offered: [],
  note: null,
  rows: [],
  said: null,
};

describe("FirstRun", () => {
  it("welcomes once, with Get started and Not now", async () => {
    const act = vi.fn();
    const started = vi.fn();
    render(<FirstRun reply={{ ...BASE, textSize: 115 }} act={act} helperSize="4.7 GB" onGetStarted={started} />);
    expect(screen.getByRole("dialog", { name: "Welcome to Nyx Agent" })).toBeInTheDocument();
    expect(screen.getByText("Text size: 115%")).toBeInTheDocument();
    expect(screen.getByText(/It also gets a helper for this PC \(about 4\.7 GB\)/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Make things bigger" }));
    expect(act).toHaveBeenLastCalledWith({ act: "bigger" });
    expect(screen.queryByRole("button", { name: "Tailor it (about 30 s)" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Get started" }));
    expect(act).toHaveBeenLastCalledWith({ act: "start", pace: "instant" });
    expect(started).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("dialog", { name: "Checking this PC…" })).toBeInTheDocument();
  });

  it("Not now closes it and starts nothing", async () => {
    const act = vi.fn();
    const started = vi.fn();
    render(<FirstRun reply={BASE} act={act} helperSize="4.7 GB" onGetStarted={started} />);
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(act).toHaveBeenCalledTimes(1);
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
    expect(started).not.toHaveBeenCalled();
  });

  it("says nothing about a helper when none would download", () => {
    render(<FirstRun reply={BASE} act={vi.fn()} helperSize={null} />);
    expect(screen.queryByText(/helper/)).toBeNull();
  });

  it("closes by itself once the PC is set up, with no summary to read", async () => {
    const act = vi.fn();
    const { rerender } = render(<FirstRun reply={BASE} act={act} />);
    await userEvent.click(screen.getByRole("button", { name: "Get started" }));
    act.mockClear();
    rerender(<FirstRun reply={{ ...BASE, summary: true }} act={act} />);
    expect(act).toHaveBeenCalledTimes(1);
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
    expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
  });

  it("asks one question at a time, and Skip and Esc move on", async () => {
    const act = vi.fn();
    const question = {
      id: "talk",
      prompt: "How should I talk to you?",
      choices: [
        { label: "Friendly", value: "friendly" },
        { label: "Straight to the point", value: "direct" },
      ],
    };
    render(<FirstRun reply={{ ...BASE, question }} act={act} />);
    await userEvent.click(screen.getByRole("button", { name: "Straight to the point" }));
    expect(act).toHaveBeenLastCalledWith({ act: "answer", id: "talk", value: "direct" });
    await userEvent.click(screen.getByRole("button", { name: "Skip this one" }));
    expect(act).toHaveBeenLastCalledWith({ act: "answer", id: "talk" });
    await userEvent.keyboard("{Escape}");
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
  });
});

describe("AutoNote", () => {
  it("a change offers Undo, an offer offers Yes and Not now", async () => {
    const act = vi.fn();
    const close = vi.fn();
    const line = { key: "textSize" as const, text: "Text size: 130%", reason: "Your screen is small." };
    const { rerender } = render(<AutoNote note={{ line, offer: false }} act={act} onClose={close} />);
    expect(screen.getByRole("status")).toHaveTextContent("Text size: 130%Your screen is small.");
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(act).toHaveBeenLastCalledWith({ act: "undo", key: "textSize" });
    expect(close).toHaveBeenCalledTimes(1);
    rerender(<AutoNote note={{ line, offer: true }} act={act} onClose={close} />);
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(act).toHaveBeenLastCalledWith({ act: "dismiss", key: "textSize" });
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));
    expect(act).toHaveBeenLastCalledWith({ act: "accept", key: "textSize" });
  });
});

describe("Settings pages", () => {
  beforeEach(() => mock.autoSetup.mockReset());

  it("lists what auto setup set, with Undo or Hand back", async () => {
    const reply: AutoReply = {
      ...BASE,
      firstRun: false,
      rows: [
        { key: "textSize", label: "Text size", text: "150%. Windows shows text at 150%.", undo: true },
        { key: "theme", label: "Theme", text: "Dark. You set this.", undo: false },
      ],
    };
    mock.autoSetup.mockResolvedValue(reply);
    render(<AutoSetupPage />);
    expect(await screen.findByText("150%. Windows shows text at 150%.")).toBeInTheDocument();
    expect(mock.autoSetup).toHaveBeenCalledWith({ act: "view" });
    await userEvent.click(screen.getByRole("button", { name: "Undo Text size" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "undo", key: "textSize" });
    await userEvent.click(screen.getByRole("button", { name: "Hand back Theme" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "handBack", key: "theme" });
    expect(await screen.findByText("Theme is Nyx Agent's to tune again.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Forget what you learned" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "forget" });
  });

  it("Appearance picks a text size and reduce motion as the person's own", async () => {
    mock.autoSetup.mockResolvedValue({ ...BASE, firstRun: false, textSize: 115 });
    render(<LookRows />);
    const size = await screen.findByRole("button", { name: "115%" });
    expect(size).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(screen.getByRole("button", { name: "130%" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "set", key: "textSize", value: { t: "pct", v: 130 } });
    await userEvent.click(screen.getByRole("switch", { name: "Reduce motion" }));
    await waitFor(() =>
      expect(mock.autoSetup).toHaveBeenLastCalledWith({
        act: "set",
        key: "reduceMotion",
        value: { t: "bool", v: true },
      }),
    );
  });

  it("Appearance turns Objectives beside chat on and off as the person's own", async () => {
    mock.autoSetup.mockResolvedValue({ ...BASE, firstRun: false });
    render(<LookRows />);
    const toggle = await screen.findByRole("switch", { name: "Objectives beside chat" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(CHAT_OBJECTIVES_NOTE)).toBeVisible();
    mock.autoSetup.mockResolvedValue({ ...BASE, firstRun: false, chatObjectives: true });
    await userEvent.click(toggle);
    expect(mock.autoSetup).toHaveBeenLastCalledWith({
      act: "set",
      key: "chatObjectives",
      value: { t: "bool", v: true },
    });
    await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));
    await userEvent.click(toggle);
    expect(mock.autoSetup).toHaveBeenLastCalledWith({
      act: "set",
      key: "chatObjectives",
      value: { t: "bool", v: false },
    });
  });

  it("recovers from an initial load failure on AutoSetupPage with Try again", async () => {
    mock.autoSetup.mockRejectedValueOnce("settings unavailable");
    mock.autoSetup.mockResolvedValueOnce(BASE);
    render(<AutoSetupPage />);
    expect(await screen.findByText("settings unavailable")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Nothing set yet.")).toBeVisible();
    expect(mock.autoSetup).toHaveBeenCalledTimes(2);
  });
});
