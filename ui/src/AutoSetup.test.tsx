import { act as flush, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Act, AutoReply } from "./autoSetupApi";

const mock = vi.hoisted(() => ({
  autoSetup: vi.fn<(act: Act) => Promise<AutoReply | null>>(),
}));
vi.mock("./autoSetupApi", () => ({ autoSetup: mock.autoSetup, TEXT_STEPS: [100, 115, 130, 150] }));

import { AutoNote, AutoSetupPage, CHAT_OBJECTIVES_NOTE, FirstRun, LookRows, useAutoSetup } from "./AutoSetup";
import { CLOSED_KEY } from "./features/first-run/autoSetupNote";
import { LATER, SETUP_FAILED, SLOW_MS } from "./features/first-run/FirstRun";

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

/** An act that works, as the window gets it from useAutoSetup. */
const working = () => vi.fn<(a: Act) => Promise<boolean>>().mockResolvedValue(true);

/** The window as the app shows it: open while auto setup says first run. */
function Shell() {
  const auto = useAutoSetup();
  return auto.reply?.firstRun ? <FirstRun reply={auto.reply} act={auto.act} onClose={auto.closeFirstRun} /> : null;
}

describe("FirstRun", () => {
  afterEach(() => vi.useRealTimers());

  it("welcomes once, with Get started and Not now", async () => {
    const act = working();
    const started = vi.fn();
    render(
      <FirstRun reply={{ ...BASE, textSize: 115 }} act={act} onClose={vi.fn()} helperSize="4.7 GB" onGetStarted={started} />,
    );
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
    const act = working();
    const started = vi.fn();
    render(<FirstRun reply={BASE} act={act} onClose={vi.fn()} helperSize="4.7 GB" onGetStarted={started} />);
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(act).toHaveBeenCalledTimes(1);
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
    expect(started).not.toHaveBeenCalled();
  });

  it("says nothing about a helper when none would download", () => {
    render(<FirstRun reply={BASE} act={working()} onClose={vi.fn()} helperSize={null} />);
    expect(screen.queryByText(/helper/)).toBeNull();
  });

  it("closes by itself once the PC is set up, with no summary to read", async () => {
    const act = working();
    const { rerender } = render(<FirstRun reply={BASE} act={act} onClose={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Get started" }));
    act.mockClear();
    rerender(<FirstRun reply={{ ...BASE, summary: true }} act={act} onClose={vi.fn()} />);
    expect(act).toHaveBeenCalledTimes(1);
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
    expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
  });

  it("asks one question at a time, and Skip and Esc move on", async () => {
    const act = working();
    const question = {
      id: "talk",
      prompt: "How should I talk to you?",
      choices: [
        { label: "Friendly", value: "friendly" },
        { label: "Straight to the point", value: "direct" },
      ],
    };
    render(<FirstRun reply={{ ...BASE, question }} act={act} onClose={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Straight to the point" }));
    expect(act).toHaveBeenLastCalledWith({ act: "answer", id: "talk", value: "direct" });
    await userEvent.click(screen.getByRole("button", { name: "Skip this one" }));
    expect(act).toHaveBeenLastCalledWith({ act: "answer", id: "talk" });
    await userEvent.keyboard("{Escape}");
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
  });

  it("text size steps down as well as up, and Bigger stops at 150%", async () => {
    const act = working();
    const { rerender } = render(<FirstRun reply={{ ...BASE, textSize: 150 }} act={act} onClose={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Make things bigger" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Make things smaller" }));
    expect(act).toHaveBeenCalledTimes(1);
    expect(act).toHaveBeenLastCalledWith({ act: "set", key: "textSize", value: { t: "pct", v: 130 } });
    rerender(<FirstRun reply={{ ...BASE, textSize: 100 }} act={act} onClose={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Make things smaller" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Make things bigger" })).toBeEnabled();
  });

  it("a failed finish after setup says so, and Try again sends the finish again", async () => {
    const act = vi.fn<(a: Act) => Promise<boolean>>().mockResolvedValue(true);
    const close = vi.fn();
    const { rerender } = render(<FirstRun reply={BASE} act={act} onClose={close} />);
    await userEvent.click(screen.getByRole("button", { name: "Get started" }));
    act.mockClear();
    act.mockResolvedValueOnce(false);
    rerender(<FirstRun reply={{ ...BASE, summary: true }} act={act} onClose={close} />);
    expect(await screen.findByRole("dialog", { name: SETUP_FAILED })).toHaveTextContent(LATER);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(act).toHaveBeenCalledTimes(2);
    expect(act).toHaveBeenLastCalledWith({ act: "finish" });
    expect(close).not.toHaveBeenCalled();
  });

  it("a check that takes 20 s offers Continue", () => {
    vi.useFakeTimers();
    const close = vi.fn();
    const act = vi.fn<(a: Act) => Promise<boolean>>(() => new Promise<boolean>(() => {}));
    render(<FirstRun reply={BASE} act={act} onClose={close} />);
    fireEvent.click(screen.getByRole("button", { name: "Get started" }));
    expect(act).toHaveBeenLastCalledWith({ act: "start", pace: "instant" });
    flush(() => {
      vi.advanceTimersByTime(SLOW_MS - 1);
    });
    expect(screen.queryByRole("button")).toBeNull();
    flush(() => {
      vi.advanceTimersByTime(1);
    });
    const go = screen.getByRole("button", { name: "Continue" });
    expect(go).toHaveFocus();
    fireEvent.click(go);
    expect(close).toHaveBeenCalledTimes(1);
  });
});

describe("FirstRun in the app", () => {
  beforeEach(() => {
    mock.autoSetup.mockReset();
    localStorage.clear();
  });
  afterEach(() => {
    vi.useRealTimers();
    localStorage.clear();
  });

  it("a failed start shows Try again and Continue, and Continue closes it even when the finish fails", async () => {
    mock.autoSetup.mockImplementation(async (a) => {
      if (a.act === "start" || a.act === "finish") throw new Error("could not save");
      return BASE;
    });
    render(<Shell />);
    await userEvent.click(await screen.findByRole("button", { name: "Get started" }));
    expect(await screen.findByRole("dialog", { name: SETUP_FAILED })).toHaveTextContent(LATER);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(mock.autoSetup.mock.calls.filter(([a]) => a.act === "start")).toHaveLength(2);
    await userEvent.click(await screen.findByRole("button", { name: "Continue" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "finish" });
    expect(localStorage.getItem(CLOSED_KEY)).toBe("1");
  });

  it("a failed Not now shows Continue rather than doing nothing", async () => {
    mock.autoSetup.mockImplementation(async (a) => {
      if (a.act === "finish") throw new Error("could not save");
      return BASE;
    });
    render(<Shell />);
    await userEvent.click(await screen.findByRole("button", { name: "Not now" }));
    await userEvent.click(await screen.findByRole("button", { name: "Continue" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("after Continue, the next launch finishes quietly and keeps the window closed", async () => {
    localStorage.setItem(CLOSED_KEY, "1");
    mock.autoSetup.mockImplementation(async (a) => {
      if (a.act === "finish") throw new Error("still could not save");
      return BASE;
    });
    const { unmount } = render(<Shell />);
    await waitFor(() => expect(mock.autoSetup).toHaveBeenCalledTimes(2));
    expect(mock.autoSetup.mock.calls.map(([a]) => a.act)).toEqual(["finish", "pass"]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(localStorage.getItem(CLOSED_KEY)).toBe("1");
    unmount();

    mock.autoSetup.mockReset();
    mock.autoSetup.mockResolvedValue({ ...BASE, firstRun: false });
    render(<Shell />);
    await waitFor(() => expect(localStorage.getItem(CLOSED_KEY)).toBeNull());
    expect(mock.autoSetup).toHaveBeenNthCalledWith(1, { act: "finish" });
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

  it("lists what auto setup set, with Undo or Hand back and inline confirm for Forget", async () => {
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

    // Undo and Hand back remain one-click with no confirm row.
    await userEvent.click(screen.getByRole("button", { name: "Undo Text size" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "undo", key: "textSize" });
    expect(screen.queryByRole("group", { name: "Forget what auto setup learned?" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Hand back Theme" }));
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "handBack", key: "theme" });
    const startOver = screen.getByRole("heading", { name: "Start over" }).closest<HTMLElement>(".settings-group")!;
    expect(await within(startOver).findByRole("status")).toHaveTextContent("Theme is Nyx Agent's to tune again.");

    // Forget what you learned opens inline ConfirmRow; Keep cancels without calling autoSetup.
    mock.autoSetup.mockClear();
    await userEvent.click(screen.getByRole("button", { name: "Forget what you learned" }));
    const confirm = screen.getByRole("group", { name: "Forget what auto setup learned?" });
    expect(within(startOver).getByRole("group", { name: "Forget what auto setup learned?" })).toBeVisible();
    expect(mock.autoSetup).not.toHaveBeenCalled();

    await userEvent.click(within(confirm).getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("group", { name: "Forget what auto setup learned?" })).toBeNull();
    expect(mock.autoSetup).not.toHaveBeenCalled();

    // Confirming Forget sends the request, closes the row, and shows status beside Start over.
    await userEvent.click(screen.getByRole("button", { name: "Forget what you learned" }));
    const confirmAgain = screen.getByRole("group", { name: "Forget what auto setup learned?" });
    await userEvent.click(within(confirmAgain).getByRole("button", { name: "Forget" }));
    expect(mock.autoSetup).toHaveBeenCalledTimes(1);
    expect(mock.autoSetup).toHaveBeenLastCalledWith({ act: "forget" });
    expect(screen.queryByRole("group", { name: "Forget what auto setup learned?" })).toBeNull();
    expect(await within(startOver).findByRole("status")).toHaveTextContent("Forgot what auto setup learned.");
  });

  it("disables AutoSetupPage buttons while a request runs and prevents duplicate sends", async () => {
    const reply: AutoReply = {
      ...BASE,
      firstRun: false,
      rows: [
        { key: "textSize", label: "Text size", text: "150%.", undo: true },
        { key: "theme", label: "Theme", text: "Dark.", undo: false },
      ],
    };
    let finish!: (next: AutoReply) => void;
    mock.autoSetup.mockResolvedValueOnce(reply).mockImplementationOnce(
      () =>
        new Promise<AutoReply>((resolve) => {
          finish = resolve;
        }),
    );
    render(<AutoSetupPage />);
    expect(await screen.findByRole("button", { name: "Undo Text size" })).toBeEnabled();

    await userEvent.click(screen.getByRole("button", { name: "Forget what you learned" }));
    const confirm = screen.getByRole("group", { name: "Forget what auto setup learned?" });
    const forgetBtn = within(confirm).getByRole("button", { name: "Forget" });
    await userEvent.click(forgetBtn);

    expect(screen.getByRole("button", { name: "Undo Text size" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Hand back Theme" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Hand everything back" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Forget what you learned" })).toBeDisabled();
    expect(forgetBtn).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Undo Text size" }));
    fireEvent.click(forgetBtn);
    expect(mock.autoSetup).toHaveBeenCalledTimes(2);

    flush(() => finish({ ...reply, rows: [] }));
    expect(await screen.findByRole("button", { name: "Hand everything back" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Forget what you learned" })).toBeEnabled();
    expect(screen.queryByRole("group", { name: "Forget what auto setup learned?" })).toBeNull();
  });

  it("shows action errors beside Start over with role=alert", async () => {
    const reply: AutoReply = {
      ...BASE,
      firstRun: false,
      rows: [{ key: "textSize", label: "Text size", text: "150%.", undo: true }],
    };
    mock.autoSetup.mockResolvedValueOnce(reply).mockRejectedValueOnce("could not save");
    render(<AutoSetupPage />);
    await userEvent.click(await screen.findByRole("button", { name: "Undo Text size" }));
    const startOver = screen.getByRole("heading", { name: "Start over" }).closest<HTMLElement>(".settings-group")!;
    const alert = await within(startOver).findByRole("alert");
    expect(alert).toHaveTextContent("could not save");
    expect(alert).toHaveClass("status--error");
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
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("settings unavailable");
    expect(alert).toHaveClass("status--error");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Nothing set yet.")).toBeVisible();
    expect(mock.autoSetup).toHaveBeenCalledTimes(2);
  });

  it("shows an error card and retries when Appearance options fail to load in LookRows", async () => {
    mock.autoSetup.mockRejectedValueOnce("appearance unavailable");
    mock.autoSetup.mockResolvedValueOnce({ ...BASE, firstRun: false, textSize: 115 });
    render(<LookRows />);
    const alert = await screen.findByRole("alert", { name: "Appearance options error" });
    expect(alert).toHaveTextContent("appearance unavailable");
    await userEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "115%" })).toHaveAttribute("aria-pressed", "true");
    expect(mock.autoSetup).toHaveBeenCalledTimes(2);
  });

  it("renders nothing in LookRows when autoSetup resolves with null outside desktop", async () => {
    mock.autoSetup.mockResolvedValueOnce(null);
    const { container } = render(<LookRows />);
    await waitFor(() => expect(mock.autoSetup).toHaveBeenCalledWith({ act: "view" }));
    await waitFor(() => expect(container).toBeEmptyDOMElement());
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });
});
