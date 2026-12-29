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
        frontierReady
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
        frontierReady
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
        frontierReady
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
        frontierReady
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
        frontierReady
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
        frontierReady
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
        frontierReady={false}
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
        frontierReady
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
        frontierReady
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
        frontierReady
        resourcesFree={false}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: /Cloud · Grok 4.7/ }));
    expect(screen.getByRole("tooltip")).toHaveTextContent(
      "This reply used the model named on the badge.",
    );
  });

  it("shows Free · model, why, and what it saved", async () => {
    const { container } = render(
      <RoutePill
        text="GLM 5.3"
        place="free"
        reason="cost:free_local_cold"
        savedTokens={2400}
        cloudReady
        frontierReady
        resourcesFree
      />,
    );
    const pill = screen.getByRole("button", {
      name: "Free · GLM 5.3. Used a free cloud model — local model wasn't loaded. Estimated 2,400 frontier tokens saved.",
    });
    expect(pill).toHaveClass("badge", "model-badge", "route-pill");
    expect(screen.queryByRole("tooltip")).toBeNull();
    await userEvent.tab();
    expect(pill).toHaveFocus();
    const tip = screen.getByRole("tooltip");
    expect(tip).toHaveTextContent("Used a free cloud model — local model wasn't loaded.");
    expect(container.querySelector(".route-pill-saved")).toHaveTextContent(
      /^Estimated 2,400 frontier tokens saved$/,
    );
    await userEvent.tab();
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it.each([
    { place: "free", frontierReady: true, resourcesFree: true, buttons: ["Retry on Frontier", "Keep Local"] },
    { place: "free", frontierReady: true, resourcesFree: false, buttons: ["Retry on Frontier"] },
    { place: "free", frontierReady: false, resourcesFree: true, buttons: ["Keep Local"] },
    { place: "local", frontierReady: true, resourcesFree: true, buttons: ["Retry on Frontier"] },
    { place: "local", frontierReady: false, resourcesFree: true, buttons: [] },
    { place: "cloud", frontierReady: true, resourcesFree: true, buttons: ["Keep Local"] },
  ])("offers $buttons on a $place reply (frontier $frontierReady, idle $resourcesFree)", (at) => {
    render(
      <RoutePill
        text="Model"
        place={at.place}
        cloudReady
        frontierReady={at.frontierReady}
        resourcesFree={at.resourcesFree}
        onRetryFrontier={() => {}}
        onKeepLocal={() => {}}
      />,
    );
    const [, ...rest] = screen.getAllByRole("button").map((b) => b.textContent);
    expect(rest).toEqual(at.buttons);
    expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
  });

  it("keeps the tip inside a narrow window, under a pill at the very top", async () => {
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return (
        this.classList.contains("route-pill-tip")
          ? { left: 900, right: 1180, top: -20, bottom: 10 }
          : { left: 0, right: 1024, top: 0, bottom: 700 }
      ) as DOMRect;
    });
    render(<RoutePill text="GLM 5.3" place="free" cloudReady frontierReady resourcesFree />);
    await userEvent.tab();
    const tip = screen.getByRole("tooltip");
    // jsdom's window is 1024 wide: 1024 - 8 - 1180.
    expect(tip.style.left).toBe("-164px");
    expect(tip).toHaveAttribute("data-below");
    rect.mockRestore();
  });
});
