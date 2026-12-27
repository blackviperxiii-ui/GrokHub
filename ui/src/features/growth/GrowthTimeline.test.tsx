import "@testing-library/jest-dom/vitest";
import { render, screen, within, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GrowthEntry } from "./growthApi";
import { GrowthTimeline } from "./GrowthTimeline";

const api = vi.hoisted(() => ({ getGrowth: vi.fn(), actGrowth: vi.fn() }));
vi.mock("./growthApi", () => api);

const item: GrowthEntry = {
  id: "playbook:1", title: "Start with the answer", kind: "playbook", why: "Repeated signal",
  atMs: 1_800_000_000_000, pinned: false, actions: ["pin", "forget", "wrong"], diff: [],
};
const soul: GrowthEntry = {
  id: "soul:9", title: "How Nyx responds", kind: "soul", why: "Repeated tone evidence",
  atMs: 1_900_000_000_000, pinned: false, actions: ["undo"], diff: ["- Old tone", "+ New tone"],
};
function pane() {
  return <GrowthTimeline beliefs={[]} personal={[]} busy={false} onBelief={vi.fn()} onPersonal={vi.fn()} />;
}
describe("Growth timeline", () => {
  beforeEach(() => vi.resetAllMocks());

  it("retries a failed initial read and sorts real dated events newest first", async () => {
    api.getGrowth.mockRejectedValueOnce(new Error("Read error")).mockResolvedValueOnce([item, soul]);
    const user = userEvent.setup();
    render(pane());
    expect(await screen.findByText(/Read error/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry Growth" }));
    const list = await screen.findByRole("list", { name: "Recent Growth activity" });
    expect(within(list).getAllByRole("listitem").map((row) => row.getAttribute("aria-label"))).toEqual([soul.title, item.title]);
    await user.click(within(list).getByText("Show changed lines"));
    expect(within(list).getByText(/\+ New tone/)).toBeVisible();
    expect(within(list).getByText("Repeated signal")).toBeInTheDocument();
  });

  it("names a tone change and its actions in plain words", async () => {
    api.getGrowth.mockResolvedValue([soul]);
    render(pane());
    const row = await screen.findByRole("listitem", { name: "How Nyx responds" });
    expect(within(row).getByText(/^Tone & style update · /)).toBeVisible();
    expect(screen.getByText("Recent changes and the evidence behind them. Only actions available for each item are shown.")).toBeVisible();
    expect(screen.queryByText(/SOUL\.md/)).toBeNull();
  });

  it("shows only saved action results and rereads that state on a reload", async () => {
    const pinned = { ...item, pinned: true, actions: ["forget", "wrong"] };
    api.getGrowth.mockResolvedValueOnce([item]).mockResolvedValueOnce([pinned]);
    api.actGrowth.mockResolvedValueOnce([pinned]);
    const user = userEvent.setup();
    const view = render(pane());
    await user.click(await screen.findByRole("button", { name: "Pin (Always)" }));
    expect(api.actGrowth).toHaveBeenCalledWith(item, "pin");
    await waitFor(() => expect(screen.getByText(/· Pinned/)).toBeVisible());
    view.unmount();
    render(pane());
    expect(await screen.findByText(/· Pinned/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Pin (Always)" })).not.toBeInTheDocument();
  });

  it("leaves the original item visible if Undo fails safely", async () => {
    api.getGrowth.mockResolvedValue([soul]);
    api.actGrowth.mockRejectedValueOnce(new Error("SOUL.md changed"));
    const user = userEvent.setup();
    render(pane());
    await user.click(await screen.findByRole("button", { name: "Undo" }));
    expect(await screen.findByText("SOUL.md changed")).toBeVisible();
    expect(screen.getByRole("listitem", { name: soul.title })).toBeInTheDocument();
  });
});
