import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ROUTE_WHY } from "./reasons";
import { RoutePill } from "./RoutePill";

describe("RoutePill", () => {
  it("shows Local · model and the reason on click", async () => {
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="offline:local"
        cloudReady
        resourcesFree
      />,
    );
    const pill = screen.getByRole("button", { name: /Local · Gemma 4 E2B/ });
    expect(pill).toHaveAttribute("title", ROUTE_WHY["offline:local"]);
    await userEvent.click(pill);
    expect(screen.getByRole("tooltip")).toHaveTextContent(ROUTE_WHY["offline:local"]);
  });

  it("retries on frontier from a local reply", async () => {
    const onRetryFrontier = vi.fn();
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="local:default"
        cloudReady
        resourcesFree
        onRetryFrontier={onRetryFrontier}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Retry on Frontier" }));
    expect(onRetryFrontier).toHaveBeenCalledTimes(1);
  });

  it("hides Retry behind a one-line hint when cloud is not signed in", () => {
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="local:no_keys"
        cloudReady={false}
        resourcesFree
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
    expect(screen.getByText("Cloud isn't signed in")).toBeVisible();
  });

  it("keeps a cloud reply local when resources are free", async () => {
    const onKeepLocal = vi.fn();
    render(
      <RoutePill
        text="Grok 4.7"
        place="cloud"
        reason="chat:online_first"
        cloudReady
        resourcesFree
        onKeepLocal={onKeepLocal}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Keep Local" }));
    expect(onKeepLocal).toHaveBeenCalledTimes(1);
  });

  it("hides Keep Local when the computer is busy", () => {
    render(
      <RoutePill
        text="Grok 4.7"
        place="cloud"
        reason="auto:contended_online"
        cloudReady
        resourcesFree={false}
        onKeepLocal={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Keep Local" })).toBeNull();
  });

  it("falls back to a generic why for an unknown reason code", async () => {
    render(
      <RoutePill
        text="Grok 4.7"
        place="cloud"
        reason="not:a:real:code"
        cloudReady
        resourcesFree={false}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: /Cloud · Grok 4.7/ }));
    expect(screen.getByRole("tooltip")).toHaveTextContent(
      "This reply used the model named on the badge.",
    );
  });
});
