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

  it("a local reply without a warning shows no slow-model advisory", () => {
    render(
      <RoutePill text="Gemma 4 E2B" place="local" cloudReady frontierReady />,
    );
    expect(screen.queryByRole("paragraph")).toBeNull();
    expect(document.querySelector('[data-role="model-warning"]')).toBeNull();
    expect(document.body.textContent).not.toMatch(/answering slowly|smaller model/i);
  });

  it("still shows a genuine warning under the pill", () => {
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        warning="The picture wasn't read: the model that answered on this computer can't see pictures."
        cloudReady
        frontierReady
      />,
    );
    expect(screen.getByRole("paragraph")).toHaveTextContent(/picture wasn't read/);
    expect(document.querySelector('[data-role="model-warning"]')).toBeTruthy();
  });

  it("shows the reason on hover without moving Retry", async () => {
    const { container } = render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="local:default"
        cloudReady
        frontierReady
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
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
  });

  it("hides Retry behind a one-line hint when cloud was wanted and not signed in", () => {
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="local:cloud_wanted_unsigned"
        cloudReady={false}
        frontierReady={false}
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
    expect(screen.getByText("Cloud isn't signed in")).toBeVisible();
  });

  it.each([
    { label: "generic no_keys", place: "local", reason: "local:no_keys", cloudReady: false, allowRetry: true },
    { label: "local default", place: "local", reason: "local:default", cloudReady: false, allowRetry: true },
    { label: "light chat local", place: "local", reason: "route:light_chat_local", cloudReady: false, allowRetry: true },
    { label: "cost local warm", place: "local", reason: "cost:local_warm", cloudReady: false, allowRetry: true },
    { label: "missing reason", place: "local", reason: undefined, cloudReady: false, allowRetry: true },
    { label: "cloud ready", place: "local", reason: "local:cloud_wanted_unsigned", cloudReady: true, allowRetry: true },
    { label: "privacy local only", place: "local", reason: "privacy:local_only", cloudReady: false, allowRetry: true },
    { label: "adult local only", place: "local", reason: "adult:local_only", cloudReady: false, allowRetry: true },
    { label: "always local", place: "local", reason: "mode:always_local", cloudReady: false, allowRetry: true },
    { label: "stage0 local only", place: "local", reason: "stage0:local_only", cloudReady: false, allowRetry: true },
    { label: "retry disabled", place: "local", reason: "local:cloud_wanted_unsigned", cloudReady: false, allowRetry: false },
    { label: "free cloud", place: "free", reason: "local:cloud_wanted_unsigned", cloudReady: false, allowRetry: true },
    { label: "cloud reply", place: "cloud", reason: "local:cloud_wanted_unsigned", cloudReady: false, allowRetry: true },
  ])("hides Cloud isn't signed in for $label", (c) => {
    render(
      <RoutePill
        text="Gemma 4 E2B"
        place={c.place}
        reason={c.reason}
        cloudReady={c.cloudReady}
        frontierReady={false}
        allowRetry={c.allowRetry}
        onRetryFrontier={() => {}}
      />,
    );
    expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
  });

  it.each([undefined, 0])("omits saved tokens from title, aria-label, and tooltip when savedTokens is %s", async (savedTokens) => {
    const { container } = render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="cost:local_warm"
        savedTokens={savedTokens}
        cloudReady={false}
        frontierReady={false}
      />,
    );
    const pill = screen.getByRole("button", { name: /Local · Gemma 4 E2B/ });
    expect(pill.getAttribute("title")).not.toMatch(/tokens saved/i);
    expect(pill.getAttribute("aria-label")).not.toMatch(/tokens saved/i);
    await userEvent.click(pill);
    expect(screen.getByRole("tooltip")).not.toHaveTextContent(/tokens saved/i);
    expect(container.querySelector(".route-pill-saved")).toBeNull();
  });

  it("keeps positive saved tokens wording identical in title, aria-label, and tooltip", async () => {
    const { container } = render(
      <RoutePill
        text="Gemma 4 E2B"
        place="local"
        reason="cost:local_warm"
        savedTokens={2400}
        cloudReady={false}
        frontierReady={false}
      />,
    );
    const pill = screen.getByRole("button", { name: /Local · Gemma 4 E2B/ });
    const expected = "Estimated 2,400 frontier tokens saved";
    expect(pill.getAttribute("title")).toContain(expected);
    expect(pill.getAttribute("aria-label")).toContain(expected);
    await userEvent.hover(pill);
    expect(screen.getByRole("tooltip")).toHaveTextContent(expected);
    expect(container.querySelector(".route-pill-saved")).toHaveTextContent(expected);
  });

  it("falls back to a generic why for an unknown reason code", async () => {
    render(
      <RoutePill
        text="Grok 4.7"
        place="cloud"
        reason="not:a:real:code"
        cloudReady
        frontierReady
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
    { place: "free", frontierReady: true, buttons: ["Retry on Frontier"] },
    { place: "free", frontierReady: false, buttons: [] },
    { place: "local", frontierReady: true, buttons: ["Retry on Frontier"] },
    { place: "local", frontierReady: false, buttons: [] },
    { place: "cloud", frontierReady: true, buttons: [] },
  ])("offers $buttons on a $place reply (frontier $frontierReady)", (at) => {
    render(
      <RoutePill
        text="Model"
        place={at.place}
        cloudReady
        frontierReady={at.frontierReady}
        onRetryFrontier={() => {}}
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
    render(<RoutePill text="GLM 5.3" place="free" cloudReady frontierReady />);
    await userEvent.tab();
    const tip = screen.getByRole("tooltip");
    // jsdom's window is 1024 wide: 1024 - 8 - 1180.
    expect(tip.style.left).toBe("-164px");
    expect(tip).toHaveAttribute("data-below");
    rect.mockRestore();
  });
});
