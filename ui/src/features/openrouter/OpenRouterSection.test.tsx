import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity, StrictMode, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AiModelsView, OpenRouterSignIn, OpenRouterSignInStatus, OpenRouterView } from "../../api";

const api = vi.hoisted(() => ({
  allowAiProvider: vi.fn<(id: string) => Promise<AiModelsView>>(),
  checkOpenRouter: vi.fn<() => Promise<AiModelsView>>(),
  clearSavedAnswers: vi.fn<() => Promise<AiModelsView>>(),
  connectOpenRouterKey: vi.fn<(key: string) => Promise<AiModelsView>>(),
  disconnectOpenRouter: vi.fn<() => Promise<AiModelsView>>(),
  finishOpenRouterCodeSignIn: vi.fn<(code: string) => Promise<AiModelsView>>(),
  getAiModels: vi.fn<() => Promise<AiModelsView>>(),
  openRouterSignInStatus: vi.fn<() => Promise<OpenRouterSignInStatus>>(),
  pickOpenRouterModel: vi.fn<(choice: string) => Promise<AiModelsView>>(),
  refreshOpenRouterModels: vi.fn<(due: boolean) => Promise<AiModelsView>>(),
  setFreeCloud: vi.fn<(on: boolean) => Promise<AiModelsView>>(),
  setOpenRouterRetain: vi.fn<(on: boolean) => Promise<AiModelsView>>(),
  setReuseSavedAnswers: vi.fn<(on: boolean) => Promise<AiModelsView>>(),
  startOpenRouterCodeSignIn: vi.fn<() => Promise<OpenRouterSignIn>>(),
  startOpenRouterSignIn: vi.fn<() => Promise<OpenRouterSignIn>>(),
  stopOpenRouterSignIn: vi.fn<() => Promise<void>>(),
  waitOpenRouterSignIn: vi.fn<() => Promise<AiModelsView>>(),
}));
vi.mock("../../api", () => api);

import { dayEndsAt } from "./copy";
import { DISCONNECTED } from "./fixtures";
import { MODELS_LATE_MS, MODELS_POLL_MS, PAUSE_POLL_MS, OpenRouterSection, OpenRouterWelcome } from "./OpenRouterSection";
import { PROVIDERS_CHANGED } from "./providersChanged";

const LINK: OpenRouterSignIn = { url: "https://openrouter.ai/auth?state=s", opened: true, why: "" };
const NOTE =
  "Use free AI models with a free OpenRouter account. Signing in lets Nyx Agent send your chats and relevant memory to OpenRouter. You can disconnect any time.";

const CONNECTED: OpenRouterView = {
  ...DISCONNECTED,
  connection: "connected",
  freeOnly: true,
  freeLimit: 50,
  freeRemaining: 47,
  freeModels: 21,
};

function page(openrouter: OpenRouterView): AiModelsView {
  return { openrouter } as AiModelsView;
}

function later<T>() {
  let settle: (value: T) => void = () => undefined;
  let refuse: (err: unknown) => void = () => undefined;
  const promise = new Promise<T>((resolve, reject) => {
    settle = resolve;
    refuse = reject;
  });
  return { promise, settle, refuse };
}

const reload = vi.fn();

function Page({ first }: { first: OpenRouterView }) {
  const [view, setView] = useState(first);
  return <OpenRouterSection view={view} onView={(next) => setView(next.openrouter)} reload={reload} />;
}

const show = (over: Partial<OpenRouterView> = {}) => render(<Page first={{ ...DISCONNECTED, ...over }} />);
const button = (name: string) => screen.getByRole("button", { name });

beforeEach(() => {
  vi.resetAllMocks();
  api.openRouterSignInStatus.mockResolvedValue({ waiting: null, code: null });
  api.stopOpenRouterSignIn.mockResolvedValue(undefined);
});
afterEach(() => vi.useRealTimers());

describe("connecting", () => {
  it("says what connecting does right under the button, and connects in one click", async () => {
    const wait = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    api.waitOpenRouterSignIn.mockReturnValue(wait.promise);
    const heard = vi.fn();
    window.addEventListener(PROVIDERS_CHANGED, heard, { once: true });
    show();
    expect(button("Connect OpenRouter").nextElementSibling).toHaveTextContent(NOTE);
    await userEvent.click(button("Connect OpenRouter"));
    expect(await screen.findByText(/within 10 minutes/)).toBeVisible();
    expect(screen.getByLabelText("OpenRouter sign-in link")).toHaveValue(LINK.url);
    expect(button("Copy link")).toBeVisible();
    wait.settle(page(CONNECTED));
    expect(await screen.findByText("21 free models are ready. 47 of 50 free requests left today.")).toBeVisible();
    expect(screen.getByRole("combobox", { name: "Models" })).toHaveDisplayValue("Free — automatic");
    // No Allow step, and a waiting chat hears of it.
    expect(api.allowAiProvider).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: /Allow/ })).toBeNull();
    expect(heard).toHaveBeenCalledTimes(1);
  });

  it("shows why no browser opened next to the link", async () => {
    api.startOpenRouterSignIn.mockResolvedValue({ ...LINK, opened: false, why: "No browser found" });
    api.waitOpenRouterSignIn.mockReturnValue(new Promise(() => {}));
    show();
    await userEvent.click(button("Connect OpenRouter"));
    expect(await screen.findByText("Your browser didn't open. Open this link to sign in: (No browser found)")).toBeVisible();
  });

  it.each(["Connection cancelled", "OpenRouter sign-in timed out", "This computer's keychain can't be reached."])(
    "says %s and offers another try",
    async (why) => {
      api.startOpenRouterSignIn.mockResolvedValue(LINK);
      api.waitOpenRouterSignIn.mockRejectedValueOnce(why).mockResolvedValueOnce(page(CONNECTED));
      show();
      await userEvent.click(button("Connect OpenRouter"));
      expect(await screen.findByRole("alert")).toHaveTextContent(why);
      await userEvent.click(button("Try again"));
      expect(await screen.findByText(/21 free models are ready/)).toBeVisible();
      expect(screen.queryByRole("alert")).toBeNull();
    },
  );

  it("shows a refused start without waiting", async () => {
    api.startOpenRouterSignIn.mockRejectedValue("Keychain locked");
    show();
    await userEvent.click(button("Connect OpenRouter"));
    expect(await screen.findByRole("alert")).toHaveTextContent("Keychain locked");
    expect(api.waitOpenRouterSignIn).not.toHaveBeenCalled();
  });

  it("cancels in one click and says nothing more when the wait ends", async () => {
    const wait = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    api.waitOpenRouterSignIn.mockReturnValue(wait.promise);
    show();
    await userEvent.click(button("Connect OpenRouter"));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
    expect(button("Connect OpenRouter")).toBeEnabled();
    await act(async () => wait.refuse("OpenRouter sign-in stopped"));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("goes on when the page is left and is picked up when it comes back", async () => {
    const first = later<AiModelsView>();
    const second = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    api.waitOpenRouterSignIn.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const left = show();
    await userEvent.click(button("Connect OpenRouter"));
    await screen.findByText(/within 10 minutes/);
    left.unmount();
    expect(api.stopOpenRouterSignIn).not.toHaveBeenCalled();

    api.openRouterSignInStatus.mockResolvedValue({ waiting: LINK, code: null });
    show();
    expect(await screen.findByText(/within 10 minutes/)).toBeVisible();
    await act(async () => first.refuse("This sign-in moved to a newer page."));
    expect(screen.queryByRole("alert")).toBeNull();
    second.settle(page(CONNECTED));
    expect(await screen.findByText(/21 free models are ready/)).toBeVisible();
  });

  it.each(["connected", "cancelled"])("shows what came of it when Settings was hidden meanwhile: %s", async (end) => {
    const wait = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    api.waitOpenRouterSignIn.mockReturnValue(wait.promise);
    const at = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <Page first={DISCONNECTED} />
      </Activity>
    );
    const { rerender } = render(at("visible"));
    await userEvent.click(button("Connect OpenRouter"));
    await screen.findByText(/within 10 minutes/);
    rerender(at("hidden"));
    await act(async () => {
      if (end === "connected") wait.settle(page(CONNECTED));
      else wait.refuse("Connection cancelled");
    });
    rerender(at("visible"));
    if (end === "connected") expect(await screen.findByText(/21 free models are ready/)).toBeVisible();
    else expect(await screen.findByRole("alert")).toHaveTextContent("Connection cancelled");
    expect(screen.queryByText("Waiting")).toBeNull();
  });

  it("picks a waiting sign-in up once under StrictMode", async () => {
    api.openRouterSignInStatus.mockResolvedValue({ waiting: LINK, code: null });
    api.waitOpenRouterSignIn.mockReturnValue(new Promise(() => {}));
    render(
      <StrictMode>
        <Page first={DISCONNECTED} />
      </StrictMode>,
    );
    await screen.findByText(/within 10 minutes/);
    expect(api.waitOpenRouterSignIn).toHaveBeenCalledTimes(1);
  });
});

describe("other ways in", () => {
  it("connects with a pasted code, and a wrong one can be tried again", async () => {
    api.startOpenRouterCodeSignIn.mockResolvedValue(LINK);
    api.finishOpenRouterCodeSignIn.mockRejectedValueOnce("OpenRouter didn't hand over a key (HTTP 403)").mockResolvedValueOnce(page(CONNECTED));
    show();
    await userEvent.click(button("Use a code instead"));
    const field = await screen.findByLabelText("Code from OpenRouter");
    await userEvent.type(field, "wrong{Enter}");
    // Sent, and gone from the page.
    expect(field).toHaveValue("");
    expect(await screen.findByRole("alert")).toHaveTextContent("HTTP 403");
    await userEvent.type(screen.getByLabelText("Code from OpenRouter"), "right{Enter}");
    expect(await screen.findByText(/21 free models are ready/)).toBeVisible();
    expect(api.finishOpenRouterCodeSignIn.mock.calls).toEqual([["wrong"], ["right"]]);
  });

  it("switches from a waiting browser to a code", async () => {
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    const wait = later<AiModelsView>();
    api.waitOpenRouterSignIn.mockReturnValue(wait.promise);
    api.startOpenRouterCodeSignIn.mockResolvedValue(LINK);
    show();
    await userEvent.click(button("Connect OpenRouter"));
    await userEvent.click(await screen.findByRole("button", { name: "Use a code instead" }));
    await act(async () => wait.refuse("OpenRouter sign-in stopped"));
    expect(await screen.findByLabelText("Code from OpenRouter")).toBeVisible();
  });

  it("cancels a key on its way and reads where that left things", async () => {
    const sent = later<AiModelsView>();
    api.connectOpenRouterKey.mockReturnValue(sent.promise);
    show();
    await userEvent.click(button("Use an API key"));
    await userEvent.type(screen.getByLabelText("OpenRouter API key"), "sk-abcdefghijklmnopqrstuv{Enter}");
    await userEvent.click(button("Cancel"));
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
    await act(async () => sent.refuse("OpenRouter sign-in stopped"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(button("Connect OpenRouter")).toBeEnabled();
  });

  it("asks for the code again when the page comes back", async () => {
    api.openRouterSignInStatus.mockResolvedValue({ waiting: null, code: LINK });
    show();
    expect(await screen.findByLabelText("Code from OpenRouter")).toBeVisible();
  });

  it("connects with a pasted key and empties the field as it leaves", async () => {
    const sent = later<AiModelsView>();
    api.connectOpenRouterKey.mockReturnValue(sent.promise);
    show();
    await userEvent.click(button("Use an API key"));
    const field = screen.getByLabelText("OpenRouter API key");
    expect(field).toHaveAttribute("type", "password");
    await userEvent.type(field, "sk-abcdefghijklmnopqrstuv{Enter}");
    expect(field).toHaveValue("");
    expect(api.connectOpenRouterKey).toHaveBeenCalledWith("sk-abcdefghijklmnopqrstuv");
    sent.settle(page(CONNECTED));
    expect(await screen.findByText(/21 free models are ready/)).toBeVisible();
  });
});

describe("a saved connection", () => {
  it("disconnects from the menu in one click and links to OpenRouter's keys page", async () => {
    api.disconnectOpenRouter.mockResolvedValue(page(DISCONNECTED));
    show(CONNECTED);
    await userEvent.click(button("OpenRouter options"));
    await userEvent.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "Disconnect" }));
    expect(api.disconnectOpenRouter).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("link", { name: "Delete the key on OpenRouter too" })).toHaveAttribute(
      "href",
      "https://openrouter.ai/settings/keys",
    );
    expect(button("Connect OpenRouter")).toBeEnabled();
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("disconnects with a code form open, and the form goes too", async () => {
    api.startOpenRouterCodeSignIn.mockResolvedValue(LINK);
    api.openRouterSignInStatus.mockResolvedValue({ waiting: null, code: LINK });
    api.disconnectOpenRouter.mockResolvedValue(page(DISCONNECTED));
    show(CONNECTED);
    await screen.findByLabelText("Code from OpenRouter");
    await userEvent.click(button("OpenRouter options"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Disconnect" }));
    expect(await screen.findByRole("link", { name: "Delete the key on OpenRouter too" })).toBeVisible();
    expect(screen.queryByLabelText("Code from OpenRouter")).toBeNull();
  });

  it("reads the page again when a disconnect only got part of the way", async () => {
    api.disconnectOpenRouter.mockRejectedValue("The keyring isn't available");
    show(CONNECTED);
    await userEvent.click(button("OpenRouter options"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Disconnect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The keyring isn't available");
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("reconnects from the menu", async () => {
    api.startOpenRouterSignIn.mockResolvedValue(LINK);
    api.waitOpenRouterSignIn.mockRejectedValue("Connection cancelled");
    show(CONNECTED);
    await userEvent.click(button("OpenRouter options"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Reconnect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Connection cancelled");
    // The connection it had is still shown.
    expect(screen.getByText("Connected")).toBeVisible();
  });

  it("lets paid models in and says what that uses", async () => {
    api.pickOpenRouterModel.mockResolvedValue(page({ ...CONNECTED, freeOnly: false }));
    show(CONNECTED);
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Models" }), "Free and paid — automatic");
    expect(api.pickOpenRouterModel).toHaveBeenCalledWith("auto");
    expect(await screen.findByText(/Paid models use the credit/)).toBeVisible();
  });

  it.each([
    ["rateLimited", /asked for a short pause\. Your key still works/],
    ["dailyCap", `Today's 50 free requests are used up. They come back at ${dayEndsAt(new Date())}. Your key still works.`],
    ["noCredit", /owes credit/],
  ] as const)("keeps a %s account connected and says what is paused", (pause, line) => {
    show({ ...CONNECTED, pause });
    expect(screen.getByText(line)).toBeVisible();
    expect(screen.getByText("Paused")).toBeVisible();
    expect(screen.queryByRole("button", { name: /onnect/ })).toBeNull();
  });

  it("asks for a reconnect when the key was refused", () => {
    show({ connection: "reconnect" });
    expect(screen.getByText("Reconnect needed")).toBeVisible();
    expect(button("Reconnect")).toBeEnabled();
  });

  it("turns a saved key on in one click", async () => {
    api.allowAiProvider.mockResolvedValue(page(CONNECTED));
    show({ connection: "notAllowed" });
    await userEvent.click(button("Turn on OpenRouter"));
    expect(api.allowAiProvider).toHaveBeenCalledWith("openrouter");
    expect(await screen.findByText("Connected")).toBeVisible();
  });

  it("explains a locked keychain and looks again on Try again", async () => {
    show({ connection: "keychainOff" });
    expect(screen.getByText("This computer's keychain can't be reached.")).toBeVisible();
    await userEvent.click(button("Try again"));
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("sends nothing while Offline only is on, and can still disconnect", async () => {
    const { unmount } = show({ offline: true });
    expect(screen.getByText(/Offline only is on/)).toBeVisible();
    for (const name of ["Connect OpenRouter", "Use a code instead", "Use an API key"]) expect(button(name)).toBeDisabled();
    unmount();
    show({ ...CONNECTED, offline: true, stale: true });
    expect(screen.getByText(/Offline only is on/)).toBeVisible();
    expect(api.checkOpenRouter).not.toHaveBeenCalled();
    await userEvent.click(button("OpenRouter options"));
    expect(screen.getAllByRole("menuitem").map((i) => i.textContent)).toEqual(["Disconnect"]);
  });

  it("reads an old account again once, and keeps what it knew when that fails", async () => {
    api.checkOpenRouter.mockRejectedValue("Couldn't reach OpenRouter");
    show({ ...CONNECTED, stale: true });
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't reach OpenRouter");
    expect(api.checkOpenRouter).toHaveBeenCalledTimes(1);
    expect(screen.getByText(/21 free models are ready/)).toBeVisible();
  });

  it("looks for the models of a new connection until they are there", async () => {
    vi.useFakeTimers();
    const { unmount } = show({ ...CONNECTED, freeModels: 0 });
    expect(screen.getByText("Connected. Loading the free models…")).toBeVisible();
    await act(() => vi.advanceTimersByTimeAsync(MODELS_POLL_MS * 2));
    expect(reload).toHaveBeenCalledTimes(2);
    await act(() => vi.advanceTimersByTimeAsync(MODELS_LATE_MS));
    expect(screen.getByText(/haven't loaded yet/)).toBeVisible();
    unmount();
    reload.mockClear();
    show(CONNECTED);
    await act(() => vi.advanceTimersByTimeAsync(MODELS_POLL_MS * 2));
    expect(reload).not.toHaveBeenCalled();
  });
});

describe("a pause", () => {
  it.each(["rateLimited", "dailyCap"] as const)("%s goes from an open page once it is over", async (pause) => {
    vi.useFakeTimers();
    const at = (view: OpenRouterView) => <OpenRouterSection view={view} onView={() => undefined} reload={reload} />;
    const { rerender } = render(at({ ...CONNECTED, pause }));
    await act(() => vi.advanceTimersByTimeAsync(PAUSE_POLL_MS));
    expect(reload).toHaveBeenCalledTimes(1);
    rerender(at(CONNECTED));
    expect(screen.queryByText("Paused")).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(PAUSE_POLL_MS * 4));
    expect(reload).toHaveBeenCalledTimes(1);
  });
});

describe("today's free requests", () => {
  const TODAY = {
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

  it("shows the count once, and only while the connection works", () => {
    const { unmount } = show({ ...CONNECTED, today: TODAY });
    expect(screen.getByRole("meter", { name: "Free requests left today" })).toHaveAttribute("value", "37");
    expect(screen.getByText("21 free models are ready.")).toBeVisible();
    unmount();
    const without: Partial<OpenRouterView>[] = [
      {},
      { ...CONNECTED, today: TODAY, offline: true },
      { ...CONNECTED, today: TODAY, pause: "noCredit" },
    ];
    for (const over of without) {
      const page = show(over);
      expect(screen.queryByRole("meter")).toBeNull();
      page.unmount();
    }
  });

  it("stays on screen while the day is used up", () => {
    show({ ...CONNECTED, today: { ...TODAY, used: 50, pause: "dailyCap" }, pause: "dailyCap" });
    expect(screen.getByRole("meter", { name: "Free requests left today" })).toHaveAttribute("value", "0");
  });
});

describe("free cloud models to save cost", () => {
  it("is on by default, turns off with one click, and stays off after a disconnect", async () => {
    api.setFreeCloud.mockImplementation((on) => Promise.resolve(page({ ...CONNECTED, freeCloud: on })));
    api.disconnectOpenRouter.mockResolvedValue(page({ ...DISCONNECTED, freeCloud: false }));
    show(CONNECTED);
    const save = () => screen.getByRole("switch", { name: "Use free cloud models to save cost" });
    expect(save()).toBeChecked();
    await userEvent.click(save());
    expect(api.setFreeCloud.mock.calls).toEqual([[false]]);
    expect(save()).not.toBeChecked();
    await userEvent.click(button("OpenRouter options"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Disconnect" }));
    await waitFor(() => expect(save()).not.toBeChecked());
    expect(screen.getByText(/Works once OpenRouter is connected\./)).toBeInTheDocument();
  });
});

describe("Efficiency", () => {
  const SAVED = { on: true, kept: 3, savedThisWeek: 12 };
  const efficiency = () => screen.getByRole("group", { name: "Efficiency" });
  const reuse = () => within(efficiency()).getByRole("switch", { name: "Reuse saved answers for repeated tasks" });

  it("starts on with nothing saved, and no button to clear it", () => {
    show(CONNECTED);
    expect(reuse()).toHaveAttribute("aria-checked", "true");
    expect(within(efficiency()).getByRole("status")).toHaveTextContent(/^No saved answers yet$/);
    expect(within(efficiency()).queryByRole("button")).toBeNull();
  });

  it("clears in one click, by keyboard too, and keeps the week's count", async () => {
    api.clearSavedAnswers.mockResolvedValue(page({ ...CONNECTED, savedAnswers: { ...SAVED, kept: 0 } }));
    show({ ...CONNECTED, savedAnswers: SAVED });
    expect(within(efficiency()).getByRole("status")).toHaveTextContent(/^Saved 12 free requests this week$/);
    button("Clear saved answers").focus();
    await userEvent.keyboard("{Enter}");
    expect(api.clearSavedAnswers).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("button", { name: "Clear saved answers" })).toBeNull();
    expect(within(efficiency()).getByRole("status")).toHaveTextContent("Saved 12 free requests this week");
  });

  it("turns off with one click", async () => {
    api.setReuseSavedAnswers.mockImplementation((on) =>
      Promise.resolve(page({ ...CONNECTED, savedAnswers: { ...SAVED, on } })),
    );
    show({ ...CONNECTED, savedAnswers: { ...SAVED, savedThisWeek: 1 } });
    expect(within(efficiency()).getByRole("status")).toHaveTextContent(/^Saved 1 free request this week$/);
    await userEvent.click(reuse());
    expect(api.setReuseSavedAnswers.mock.calls).toEqual([[false]]);
    expect(reuse()).toHaveAttribute("aria-checked", "false");
  });

  it("is there while free models are paused or offline, and not before connecting", () => {
    for (const over of [{ pause: "dailyCap" as const }, { offline: true }]) {
      const { unmount } = show({ ...CONNECTED, ...over, savedAnswers: SAVED });
      expect(button("Clear saved answers")).toBeEnabled();
      unmount();
    }
    show();
    expect(screen.queryByRole("group", { name: "Efficiency" })).toBeNull();
  });
});

describe("the first-run welcome", () => {
  it("offers only Connect, with the same line under it", async () => {
    api.getAiModels.mockResolvedValue(page(DISCONNECTED));
    render(<OpenRouterWelcome />);
    expect((await screen.findByRole("button", { name: "Connect OpenRouter" })).nextElementSibling).toHaveTextContent(NOTE);
    expect(screen.getAllByRole("button")).toHaveLength(1);
  });

  it("stays out of the way when it can't be read", async () => {
    api.getAiModels.mockRejectedValue("Not available here");
    const { container } = render(<OpenRouterWelcome />);
    await waitFor(() => expect(api.getAiModels).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });
});
