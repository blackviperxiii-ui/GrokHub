import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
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

const clip = vi.hoisted(() => ({
  copyText: vi.fn<(text: string) => Promise<boolean>>(),
}));
vi.mock("../clipboard/copyText", () => clip);

import { CHATGPT_NOTE, CHATGPT_WAIT, ChatGptPlanCard, USAGE_URL } from "./ChatGptPlanCard";

const OUT: ChatGptPlanStatus = {
  signedIn: false,
  allowed: false,
  email: null,
  models: [],
};
const IN: ChatGptPlanStatus = {
  signedIn: true,
  allowed: true,
  email: "user@example.com",
  models: [],
};
const WAITING: ChatGptSignIn = {
  url: "https://auth.openai.com/api/accounts/authorize?client_id=waiting",
  opened: true,
  why: "",
};

/** A promise the test settles by hand. */
function held<T>() {
  let resolve!: (value: T) => void;
  let reject!: (why: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

const button = (name: string) => screen.getByRole("button", { name });
const noButton = (name: string) =>
  expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();

beforeEach(() => {
  vi.resetAllMocks();
  api.chatgptPlanStatus.mockResolvedValue(OUT);
  api.chatgptSignInStatus.mockResolvedValue({ waiting: null });
  api.stopChatGptSignIn.mockResolvedValue(undefined);
  ext.openExternal.mockResolvedValue(undefined);
  clip.copyText.mockResolvedValue(true);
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

  it("picks up a sign-in that still waits and shows the plan when it ends", async () => {
    const wait = held<ChatGptPlanStatus>();
    api.chatgptSignInStatus.mockResolvedValue({ waiting: WAITING });
    api.waitChatGptSignIn.mockReturnValue(wait.promise);
    render(<ChatGptPlanCard />);
    expect(await screen.findByText(CHATGPT_WAIT)).toBeVisible();
    expect(button("Continue with ChatGPT")).toBeDisabled();
    await act(async () => wait.resolve(IN));
    expect(await screen.findByText("Signed in as user@example.com.")).toBeVisible();
    expect(screen.queryByText(CHATGPT_WAIT)).not.toBeInTheDocument();
    expect(api.startChatGptSignIn).not.toHaveBeenCalled();
  });

  it("shows why a picked-up sign-in failed and lets you start again", async () => {
    api.chatgptSignInStatus.mockResolvedValue({ waiting: WAITING });
    api.waitChatGptSignIn.mockRejectedValue(new Error("Sign-in timed out."));
    render(<ChatGptPlanCard />);
    expect((await screen.findByRole("alert")).textContent).toBe("Sign-in timed out.");
    expect(screen.queryByText(CHATGPT_WAIT)).not.toBeInTheDocument();
    expect(button("Continue with ChatGPT")).toBeEnabled();
  });

  it("reads the plan again when the waiting sign-in was already collected", async () => {
    api.chatgptPlanStatus.mockResolvedValueOnce(OUT).mockResolvedValue(IN);
    api.chatgptSignInStatus
      .mockResolvedValueOnce({ waiting: WAITING })
      .mockResolvedValue({ waiting: null });
    api.waitChatGptSignIn.mockRejectedValue("Start signing in first.");
    render(<ChatGptPlanCard />);
    expect(await screen.findByText("Signed in as user@example.com.")).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("waits again after the page was hidden, and drops the old wait's answer", async () => {
    const first = held<ChatGptPlanStatus>();
    const second = held<ChatGptPlanStatus>();
    api.chatgptSignInStatus.mockResolvedValue({ waiting: WAITING });
    api.waitChatGptSignIn.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const page = (shown: boolean) => (
      <Activity mode={shown ? "visible" : "hidden"}>
        <ChatGptPlanCard />
      </Activity>
    );
    const { rerender } = render(page(true));
    expect(await screen.findByText(CHATGPT_WAIT)).toBeVisible();
    rerender(page(false));
    rerender(page(true));
    await waitFor(() => expect(api.waitChatGptSignIn).toHaveBeenCalledTimes(2));
    await act(async () => first.reject("The old wait failed."));
    expect(screen.queryByText("The old wait failed.")).not.toBeInTheDocument();
    expect(screen.getByText(CHATGPT_WAIT)).toBeVisible();
    await act(async () => second.resolve(IN));
    expect(await screen.findByText("Signed in as user@example.com.")).toBeVisible();
  });

  it("clears a sign-in that ended while the page was hidden", async () => {
    api.chatgptSignInStatus.mockResolvedValueOnce({ waiting: WAITING });
    api.waitChatGptSignIn.mockReturnValue(held<ChatGptPlanStatus>().promise);
    const page = (shown: boolean) => (
      <Activity mode={shown ? "visible" : "hidden"}>
        <ChatGptPlanCard />
      </Activity>
    );
    const { rerender } = render(page(true));
    expect(await screen.findByText(CHATGPT_WAIT)).toBeVisible();
    rerender(page(false));
    api.chatgptPlanStatus.mockResolvedValue(IN);
    rerender(page(true));
    expect(await screen.findByText("Signed in as user@example.com.")).toBeVisible();
    expect(screen.queryByText(CHATGPT_WAIT)).not.toBeInTheDocument();
  });

  it("offers Try again instead of Continue when the first read fails", async () => {
    api.chatgptPlanStatus.mockRejectedValueOnce(new Error("The keyring is locked."));
    render(<ChatGptPlanCard />);
    expect((await screen.findByRole("alert")).textContent).toBe("The keyring is locked.");
    noButton("Continue with ChatGPT");
    await userEvent.click(button("Try again"));
    expect(await screen.findByText("Not signed in.")).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    noButton("Try again");
    expect(button("Continue with ChatGPT")).toBeEnabled();
  });

  it("shows plain error text when Allow and Sign out fail", async () => {
    api.chatgptPlanStatus.mockResolvedValue({ ...IN, allowed: false });
    api.allowChatGptPlan.mockRejectedValue(new Error("Couldn't save the permission."));
    api.signOutChatGptPlan.mockRejectedValue({ message: "Couldn't reach the keyring." });
    render(<ChatGptPlanCard />);
    await userEvent.click(await screen.findByRole("button", { name: "Allow OpenAI" }));
    expect((await screen.findByRole("alert")).textContent).toBe("Couldn't save the permission.");
    await userEvent.click(button("Sign out of ChatGPT"));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toBe("Couldn't reach the keyring."),
    );
  });

  it("says whether the sign-in link was copied", async () => {
    api.chatgptSignInStatus.mockResolvedValue({ waiting: WAITING });
    api.waitChatGptSignIn.mockReturnValue(held<ChatGptPlanStatus>().promise);
    render(<ChatGptPlanCard />);
    await userEvent.click(await screen.findByRole("button", { name: "Copy link" }));
    expect(await screen.findByText("Link copied.")).toBeVisible();
    expect(clip.copyText).toHaveBeenCalledWith(WAITING.url);
    clip.copyText.mockResolvedValue(false);
    await userEvent.click(button("Copy link"));
    expect(await screen.findByText("Couldn't copy. Select the link and copy it.")).toBeVisible();
    expect(screen.queryByText("Link copied.")).not.toBeInTheDocument();
  });

  it("says when the usage page can't be opened", async () => {
    ext.openExternal.mockRejectedValue(new Error("No browser was found."));
    render(<ChatGptPlanCard />);
    await screen.findByText("Not signed in.");
    await userEvent.click(button("ChatGPT usage"));
    expect((await screen.findByRole("status")).textContent).toBe("No browser was found.");
    expect(button("Continue with ChatGPT")).toBeEnabled();
  });
});
