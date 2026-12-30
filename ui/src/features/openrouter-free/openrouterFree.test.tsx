import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FreeRequests } from "./api";

const transport = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("../../transport", async (real) => ({ ...(await real<object>()), call: transport.call }));

import { FreeCount } from "./FreeCount";
import { FreeMeter } from "./FreeMeter";
import { FreeStopNotice } from "./FreeStopNotice";
import { RetryCountdown } from "./RetryLine";
import { STOP_LINES, freeStopOf } from "./stop";
import { clockTime, nextUtcMidnight } from "./time";
import { FREE_POLL_MS } from "./useFreeRequests";

const TODAY: FreeRequests = {
  used: 13,
  limit: 50,
  known: true,
  reserve: 10,
  resetAt: Date.UTC(2026, 10, 8),
  minuteUsed: 3,
  perMinute: 20,
  pausedUntil: 0,
  pause: null,
};

let answers: Record<string, unknown>;
beforeEach(() => {
  answers = { free_requests: TODAY, local_model_ready: false };
  transport.call.mockReset().mockImplementation(async (name: string) => {
    if (answers[name] instanceof Error) throw answers[name];
    return answers[name];
  });
});
afterEach(() => vi.useRealTimers());

describe("today's free requests in Settings", () => {
  it("shows the count, the reserve, the reset and the minute, with nothing to change", () => {
    const { container } = render(<FreeMeter today={TODAY} />);
    expect(container.querySelector("p")).toHaveTextContent("Free requests today: 37 / 50 left");
    const meter = screen.getByRole("meter", { name: "Free requests left today" });
    expect(meter).toHaveAttribute("value", "37");
    expect(meter).toHaveAttribute("max", "50");
    expect(screen.getByText("Saved for your own messages: 10")).toBeVisible();
    expect(screen.getByText("This minute: 3 of 20")).toBeVisible();
    expect(screen.getByText(`Starts over at ${clockTime(TODAY.resetAt)}`)).toBeVisible();
    expect(container.querySelectorAll("input, button, select")).toHaveLength(0);
    expect(screen.queryByText(/Background work waits/)).toBeNull();
  });

  it.each([
    [0, 50, "50"],
    [50, 50, "0"],
    [53, 50, "0"],
    [200, 1000, "800"],
  ])("shows what is left after %i of %i", (used, limit, left) => {
    const { container } = render(<FreeMeter today={{ ...TODAY, used, limit }} />);
    expect(container.querySelector("p")).toHaveTextContent(`Free requests today: ${left} / ${limit} left`);
    expect(screen.getByRole("meter", { name: "Free requests left today" })).toHaveAttribute("value", left);
  });

  it("turns the bar amber with the reserve", () => {
    render(<FreeMeter today={{ ...TODAY, used: 40 }} />);
    const meter = screen.getByRole("meter", { name: "Free requests left today" });
    expect(meter).toHaveAttribute("value", "10");
    expect(meter).toHaveAttribute("low", "11");
  });

  it("says when only the person's messages use the rest", () => {
    const { rerender } = render(<FreeMeter today={{ ...TODAY, used: 40 }} />);
    expect(screen.getByText(/Background work waits/)).toBeVisible();
    rerender(<FreeMeter today={{ ...TODAY, used: 50 }} />);
    expect(screen.queryByText(/Background work waits/)).toBeNull();
    rerender(<FreeMeter today={{ ...TODAY, used: 0, known: false }} />);
    expect(screen.getByText(/hasn't confirmed/)).toBeVisible();
  });
});

describe("the composer's count", () => {
  it("shows what is left for a chat a free model answers, and nothing otherwise", async () => {
    const { rerender } = render(<FreeCount chat="a" busy={false} />);
    const count = await screen.findByRole("img", { name: "37 of 50 free requests left today" });
    expect(count).toHaveTextContent("37/50");
    expect(count).toHaveAttribute("title", `Free requests today: 37 / 50 left. Starts over at ${clockTime(TODAY.resetAt)}.`);
    expect(transport.call).toHaveBeenCalledWith("free_requests", { conversationId: "a" });
    answers.free_requests = null;
    rerender(<FreeCount chat="b" busy={false} />);
    await waitFor(() => expect(transport.call).toHaveBeenCalledWith("free_requests", { conversationId: "b" }));
    expect(screen.queryByText("37/50")).toBeNull();
  });

  it.each([
    [0, "50"],
    [50, "0"],
  ])("shows what is left after %i of 50", async (used, left) => {
    answers.free_requests = { ...TODAY, used };
    render(<FreeCount chat="a" busy={false} />);
    const count = await screen.findByRole("img", { name: `${left} of 50 free requests left today` });
    expect(count).toHaveTextContent(`${left}/50`);
  });

  it("reads again when a reply ends and every 15 seconds, and keeps the last count over a failed read", async () => {
    vi.useFakeTimers();
    const { rerender } = render(<FreeCount chat="a" busy />);
    await act(async () => {});
    answers.free_requests = { ...TODAY, used: 14 };
    rerender(<FreeCount chat="a" busy={false} />);
    await act(async () => {});
    expect(screen.getByText("36/50")).toBeVisible();
    answers.free_requests = new Error("offline");
    await act(async () => vi.advanceTimersByTimeAsync(FREE_POLL_MS));
    expect(screen.getByText("36/50")).toBeVisible();
    answers.free_requests = { ...TODAY, used: 41 };
    await act(async () => vi.advanceTimersByTimeAsync(FREE_POLL_MS));
    expect(screen.getByText("9/50")).toHaveAttribute("data-low", "true");
  });
});

describe("a stopped free pool", () => {
  it("knows the app's own lines, and no other error", () => {
    expect(freeStopOf(`Error: ${STOP_LINES.dailyCap}`)).toBe("dailyCap");
    expect(freeStopOf(STOP_LINES.noCredit)).toBe("noCredit");
    expect(freeStopOf(STOP_LINES.busy)).toBe("busy");
    expect(freeStopOf("HTTP 429: slow down")).toBeNull();
    expect(freeStopOf(null)).toBeNull();
  });

  it("waits for a click on Send now after the day is used up", async () => {
    const send = vi.fn();
    render(<FreeStopNotice stop="dailyCap" onSend={send} />);
    const back = clockTime(nextUtcMidnight(Date.now()));
    expect(screen.getByRole("alert")).toHaveTextContent(`They come back at ${back}.`);
    expect(send).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Send now" }));
    expect(send).toHaveBeenCalledTimes(1);
  });

  it("offers credits, a check and this computer's model when the account owes credit", async () => {
    answers.local_model_ready = true;
    const check = vi.fn().mockRejectedValueOnce(new Error("offline")).mockResolvedValue(undefined);
    const local = vi.fn();
    render(<FreeStopNotice stop="noCredit" onSend={vi.fn()} onCheck={check} onLocal={local} />);
    expect(screen.getByRole("link", { name: "Open OpenRouter credits" })).toHaveAttribute(
      "href",
      "https://openrouter.ai/settings/credits",
    );
    expect(screen.queryByRole("button", { name: "Send now" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Check again" }));
    expect(await screen.findByText("OpenRouter couldn't be reached. Try again.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(screen.queryByText(/couldn't be reached/)).toBeNull());
    await userEvent.click(await screen.findByRole("button", { name: "Use this computer's model" }));
    expect(local).toHaveBeenCalledTimes(1);
  });

  it("leaves the local model out when none is installed", async () => {
    render(<FreeStopNotice stop="noCredit" onSend={vi.fn()} onLocal={vi.fn()} />);
    await waitFor(() => expect(transport.call).toHaveBeenCalledWith("local_model_ready"));
    expect(screen.queryByRole("button", { name: "Use this computer's model" })).toBeNull();
  });

  it("starts the day over at midnight UTC on days the clocks change", () => {
    expect(nextUtcMidnight(Date.UTC(2027, 2, 14, 12))).toBe(Date.UTC(2027, 2, 15));
    expect(nextUtcMidnight(Date.UTC(2027, 10, 7, 23, 59))).toBe(Date.UTC(2027, 10, 8));
    expect(nextUtcMidnight(Date.UTC(2027, 11, 31))).toBe(Date.UTC(2028, 0, 1));
  });
});

it("counts a rate-limit wait down and stops at its end", async () => {
  vi.useFakeTimers();
  const { container } = render(<RetryCountdown until={Date.now() + 3_000} text="Rate limited, retrying" />);
  expect(container).toHaveTextContent("Rate limited, retrying in 3 s");
  await act(async () => vi.advanceTimersByTimeAsync(2_000));
  expect(container).toHaveTextContent("Rate limited, retrying in 1 s");
  await act(async () => vi.advanceTimersByTimeAsync(2_000));
  expect(container.textContent).toBe("Rate limited, retrying");
});
