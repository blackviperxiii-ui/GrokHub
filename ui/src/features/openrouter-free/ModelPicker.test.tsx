import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AiModelsView, OpenRouterView } from "../../api";

const api = vi.hoisted(() => ({
  getAiModels: vi.fn<() => Promise<AiModelsView>>(),
  pickOpenRouterModel: vi.fn<(choice: string) => Promise<AiModelsView>>(),
  refreshOpenRouterModels: vi.fn<(due: boolean) => Promise<AiModelsView>>(),
}));
vi.mock("../../api", () => api);
const transport = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("../../transport", async (real) => ({ ...(await real<object>()), call: transport.call }));

import { DISCONNECTED } from "../openrouter/fixtures";
import { FREE_VIEW } from "./fixtures";
import { ModelPicker } from "./ModelPicker";

const page = (openrouter: OpenRouterView) => ({ openrouter }) as AiModelsView;

async function open(view: OpenRouterView) {
  api.getAiModels.mockResolvedValue(page(view));
  render(<ModelPicker active chat="chat-1" busy={false} />);
  await userEvent.click(await screen.findByRole("button", { name: /^Model: / }));
  return screen.getByRole("dialog", { name: "Choose a model" });
}

beforeEach(() => vi.resetAllMocks());

describe("the composer's model selector", () => {
  it("stays away until OpenRouter is connected", async () => {
    api.getAiModels.mockResolvedValue(page(DISCONNECTED));
    const { container } = render(<ModelPicker active chat="chat-1" busy={false} />);
    await waitFor(() => expect(api.getAiModels).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });

  it("puts Free — automatic first, then the free models in the order they are tried", async () => {
    const panel = await open(FREE_VIEW);
    const free = within(panel).getByRole("group", { name: "OpenRouter Free" });
    expect(within(free).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Free — automaticUses the first free model below that is up. Never a paid one.",
      "GLM 5.3Tools · Keeps prompts, no training",
      "Flint v1.1Tools · Keeps prompts, no training",
      "Gemma 4 31BTools · Vision · Keeps prompts, no training",
      "Gemma 4 26BTools · Vision · Keeps prompts, no training",
      "Free Models RouterTools · Vision",
    ]);
    // It opens on what is picked now, for the arrow keys.
    expect(within(free).getByRole("button", { name: /^Free — automatic/ })).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(within(free).getByRole("button", { name: /^GLM/ })).toHaveFocus();
  });

  it("keeps the other free models closed, and says why one can't be picked", async () => {
    const panel = await open(FREE_VIEW);
    const others = within(panel).getByText("Other free models (2)");
    expect(others.closest("details")).not.toHaveAttribute("open");
    await userEvent.click(others);
    const barred = within(panel).getByRole("button", { name: /Particle 1/ });
    expect(barred).toBeDisabled();
    expect(barred).toHaveTextContent("Provider may train on prompts · Blocked by your OpenRouter privacy setting");
    expect(within(panel).getByRole("button", { name: /LFM 3/ })).toBeEnabled();
  });

  it("shows paid models apart, with their price", async () => {
    const panel = await open(FREE_VIEW);
    await userEvent.click(within(panel).getByText("Paid (2)"));
    expect(within(panel).getByRole("button", { name: /vendor\/reasoner/ })).toHaveTextContent("$0.50 in · $2.50 out per 1M tokens");
    await userEvent.type(within(panel).getByRole("searchbox", { name: "Find a paid model" }), "tiny");
    expect(within(panel).queryByRole("button", { name: /vendor\/reasoner/ })).toBeNull();
    expect(within(panel).getByRole("button", { name: /vendor\/tiny/ })).toHaveTextContent("$0.020 in · $0.080 out per 1M tokens");
  });

  it("offers no paid model to an account without credit", async () => {
    const panel = await open({ ...FREE_VIEW, paidReady: false });
    await userEvent.click(within(panel).getByText("Paid (2)"));
    expect(within(panel).getByRole("button", { name: /vendor\/reasoner/ })).toBeDisabled();
    expect(within(panel).getByText("Paid models need credit in your OpenRouter account.")).toBeVisible();
  });

  it("picks in one click and closes", async () => {
    const panel = await open(FREE_VIEW);
    const picked = page({ ...FREE_VIEW, pick: "recursive/flint-v1.1:free" });
    api.pickOpenRouterModel.mockResolvedValue(picked);
    api.getAiModels.mockResolvedValue(picked);
    await userEvent.click(within(panel).getByRole("button", { name: /^Flint/ }));
    expect(api.pickOpenRouterModel).toHaveBeenCalledExactlyOnceWith("recursive/flint-v1.1:free");
    const trigger = await screen.findByRole("button", { name: "Model: Flint v1.1" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(trigger).toHaveFocus();
  });

  it("stays open with the reason when a pick fails", async () => {
    const panel = await open(FREE_VIEW);
    api.pickOpenRouterModel.mockRejectedValue("OpenRouter no longer offers that model. Pick another one.");
    await userEvent.click(within(panel).getByRole("button", { name: /^Flint/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("OpenRouter no longer offers that model.");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("falls back to Free — automatic for a model OpenRouter dropped", async () => {
    api.getAiModels.mockResolvedValue(page({ ...FREE_VIEW, pick: "vendor/gone:free" }));
    render(<ModelPicker active chat="chat-1" busy={false} />);
    expect(await screen.findByRole("button", { name: "Model: Free — automatic" })).toBeVisible();
  });

  it("counts today's free requests inside the button, and drops them on a paid pick", async () => {
    const today = { used: 13, limit: 50, reserve: 10, resetAt: Date.UTC(2026, 11, 30) };
    transport.call.mockResolvedValue(today);
    const panel = await open(FREE_VIEW);
    const button = screen.getByRole("button", { name: "Model: Free — automatic" });
    expect(await within(button).findByText("37/50")).toBeVisible();
    expect(within(button).getByRole("img", { name: "37 of 50 free requests left today" })).toBeVisible();
    expect(transport.call).toHaveBeenCalledWith("free_requests", { conversationId: "chat-1" });

    transport.call.mockResolvedValue(null);
    const paid = page({ ...FREE_VIEW, freeOnly: false, pick: "vendor/reasoner" });
    api.pickOpenRouterModel.mockResolvedValue(paid);
    api.getAiModels.mockResolvedValue(paid);
    await userEvent.click(within(panel).getByText("Paid (2)"));
    await userEvent.click(within(panel).getByRole("button", { name: /^vendor\/reasoner/ }));
    await screen.findByRole("button", { name: "Model: vendor/reasoner" });
    expect(screen.queryByText("37/50")).toBeNull();
  });

  it("asks for an old list again when the window comes back", async () => {
    api.getAiModels.mockResolvedValue(page(FREE_VIEW));
    api.refreshOpenRouterModels.mockResolvedValue(page(FREE_VIEW));
    render(<ModelPicker active chat="chat-1" busy={false} />);
    await screen.findByRole("button", { name: "Model: Free — automatic" });
    expect(api.refreshOpenRouterModels).not.toHaveBeenCalled();
    await act(async () => window.dispatchEvent(new Event("focus")));
    expect(api.refreshOpenRouterModels).toHaveBeenCalledExactlyOnceWith(true);
  });
});
