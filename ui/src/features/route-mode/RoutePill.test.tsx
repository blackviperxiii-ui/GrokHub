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
    const tip = screen.getByRole("tooltip");
    expect(tip).toHaveTextContent(ROUTE_WHY["offline:local"]);
    expect(tip).toHaveClass("route-pill-tip");
    expect(getComputedStyle(tip).position).toBe("absolute");
  });

  it("shows the reason on hover without moving Retry", async () => {
    const { container } = render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="local:default"
        cloudReady
        resourcesFree
        onRetryFrontier={() => {}}
      />,
    );
    const wrap = container.querySelector(".route-pill-wrap") as HTMLElement;
    const retry = screen.getByRole("button", { name: "Retry on Frontier" });
    const before = wrap.getBoundingClientRect().height;
    await userEvent.hover(screen.getByRole("button", { name: /Local · Gemma 4 E2B/ }));
    expect(screen.getByRole("tooltip")).toHaveTextContent(ROUTE_WHY["local:default"]);
    expect(wrap.getBoundingClientRect().height).toBe(before);
    expect(retry).toBeVisible();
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
    const retry = screen.getByRole("button", { name: "Retry on Frontier" });
    expect(retry).toHaveClass("route-pill-recover");
    await userEvent.click(retry);
    expect(onRetryFrontier).toHaveBeenCalledTimes(1);
  });

  it("hides Retry while Always Local or a private chat is in effect", () => {
    const { rerender } = render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="mode:always_local"
        cloudReady
        resourcesFree
        allowRetry={false}
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
    expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
    rerender(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="adult:local_only"
        cloudReady
        resourcesFree
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
    rerender(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="stage0:local_only"
        cloudReady
        resourcesFree
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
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
    const keep = screen.getByRole("button", { name: "Keep Local" });
    expect(keep).toHaveClass("route-pill-recover");
    await userEvent.click(keep);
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
