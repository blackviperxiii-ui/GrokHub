import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatGptPlanStatus, ChatGptSignIn, ChatGptSignInStatus } from "../../api";

const api = vi.hoisted(() => ({
  chatgptPlanStatus: vi.fn<() => Promise<ChatGptPlanStatus>>(),
  startChatGptSignIn: vi.fn<() => Promise<ChatGptSignIn>>(),
  waitChatGptSignIn: vi.fn<() => Promise<ChatGptPlanStatus>>(),
  chatgptSignInStatus: vi.fn<() => Promise<ChatGptSignInStatus>>(),
  stopChatGptSignIn: vi.fn<() => Promise<void>>(),
  allowChatGptPlan: vi.fn<() => Promise<ChatGptPlanStatus>>(),
  signOutChatGptPlan: vi.fn<() => Promise<ChatGptPlanStatus>>(),
}));
vi.mock("../../api", () => api);

const ext = vi.hoisted(() => ({
  openExternal: vi.fn<(url: string) => Promise<void>>(),
}));
vi.mock("../../external", () => ext);

import { CHATGPT_NOTE, ChatGptPlanCard, USAGE_URL } from "./ChatGptPlanCard";

const OUT: ChatGptPlanStatus = {
  signedIn: false,
  allowed: false,
  email: null,
  models: [],
};

beforeEach(() => {
  vi.resetAllMocks();
  api.chatgptPlanStatus.mockResolvedValue(OUT);
  api.chatgptSignInStatus.mockResolvedValue({ waiting: null });
  api.stopChatGptSignIn.mockResolvedValue(undefined);
  ext.openExternal.mockResolvedValue(undefined);
});

describe("ChatGPT plan", () => {
  it("offers Continue with ChatGPT and opens the usage page", async () => {
    render(<ChatGptPlanCard />);
    expect(await screen.findByText("Not signed in.")).toBeVisible();
    expect(screen.getByText(CHATGPT_NOTE)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "ChatGPT usage" }));
    expect(ext.openExternal).toHaveBeenCalledWith(USAGE_URL);
  });

  it("signs in, shows the model name, and allows OpenAI", async () => {
    api.startChatGptSignIn.mockResolvedValue({
      url: "https://auth.openai.com/api/accounts/authorize?client_id=dynamic_agent_client",
      opened: true,
      why: "",
    });
    api.waitChatGptSignIn.mockResolvedValue({
      signedIn: true,
      allowed: false,
      email: "user@example.com",
      models: [{ slug: "gpt-plan", displayName: "GPT Plan" }],
    });
    api.allowChatGptPlan.mockResolvedValue({
      signedIn: true,
      allowed: true,
      email: "user@example.com",
      models: [{ slug: "gpt-plan", displayName: "GPT Plan" }],
    });
    render(<ChatGptPlanCard />);
    await userEvent.click(await screen.findByRole("button", { name: "Continue with ChatGPT" }));
    expect(await screen.findByText("Signed in as user@example.com.")).toBeVisible();
    expect(screen.getByText("GPT Plan")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Allow OpenAI" }));
    expect(api.allowChatGptPlan).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("button", { name: "Sign out of ChatGPT" })).toBeVisible();
  });

  it("shows a plan error from sign-in", async () => {
    api.startChatGptSignIn.mockRejectedValue(
      "This ChatGPT account can't use the plan with Nyx. A Plus or Pro plan is required.",
    );
    render(<ChatGptPlanCard />);
    await userEvent.click(await screen.findByRole("button", { name: "Continue with ChatGPT" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Plus or Pro");
  });
});
