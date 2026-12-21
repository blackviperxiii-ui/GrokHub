import { StrictMode } from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AiModelsView, ClaudePlan, OpenRouterSignIn, OpenRouterSignInStatus } from "./api";

const api = vi.hoisted(() => ({
  getAiModels: vi.fn<() => Promise<AiModelsView>>(),
  addAiProvider: vi.fn<(baseUrl: string, key: string) => Promise<AiModelsView>>(),
  allowAiProvider: vi.fn<(id: string) => Promise<AiModelsView>>(),
  removeAiProvider: vi.fn<(id: string) => Promise<AiModelsView>>(),
  unbenchAiModel: vi.fn<(id: string) => Promise<AiModelsView>>(),
  saveWebSearch: vi.fn<
    (backend: string, searxngUrl: string, openrouterWebSearch?: boolean) => Promise<AiModelsView>
  >(),
  saveBraveKey: vi.fn<(key: string) => Promise<AiModelsView>>(),
  startOpenRouterSignIn: vi.fn<() => Promise<OpenRouterSignIn>>(),
  waitOpenRouterSignIn: vi.fn<() => Promise<AiModelsView>>(),
  stopOpenRouterSignIn: vi.fn<() => Promise<void>>(),
  openRouterSignInStatus: vi.fn<() => Promise<OpenRouterSignInStatus>>(),
  claudePlanStatus: vi.fn<() => Promise<ClaudePlan>>(),
  claudePlanChats: vi.fn<() => Promise<{ allowed: boolean; chats: string[] }>>(),
  chatgptPlanStatus: vi.fn(),
  startChatGptSignIn: vi.fn(),
  waitChatGptSignIn: vi.fn(),
  chatgptSignInStatus: vi.fn(),
  stopChatGptSignIn: vi.fn(),
  allowChatGptPlan: vi.fn(),
  signOutChatGptPlan: vi.fn(),
}));
vi.mock("./api", () => api);

import {
  AiModels,
  ALLOW_NOTE,
  AUTO_NOTE,
  BRAVE_SET,
  BRAVE_UNSET,
  LOCAL_NOTE,
  OPENROUTER_BY_HAND,
  OPENROUTER_REOPEN,
  OPENROUTER_STOPPED,
  OPENROUTER_WAIT,
  OPENROUTER_WEB_OPT_IN_NOTE,
  SEARXNG_HIDDEN,
  SEARXNG_NOTE,
  WEB_SEARCH_NOTE,
} from "./AiModels";

const SIGN_IN_URL = "https://openrouter.ai/auth?callback_url=http%3A%2F%2F127.0.0.1%3A4000%2Fcallback&state=s";

/** A promise the test settles by hand. */
function later<T>() {
  let settle: (value: T) => void = () => undefined;
  let refuse: (err: unknown) => void = () => undefined;
  const promise = new Promise<T>((resolve, reject) => {
    settle = resolve;
    refuse = reject;
  });
  return { promise, settle, refuse };
}

const EMPTY: AiModelsView = {
  providers: [],
  benched: [],
  table: [],
  tableBuiltAt: 0,
  locked: "",
  webSearch: {
    backend: "duckduckgo",
    backends: [
      { id: "duckduckgo", label: "DuckDuckGo Lite (free, no key)" },
      { id: "searxng", label: "SearXNG (self-hosted URL)" },
      { id: "brave", label: "Brave Search (your API key)" },
    ],
    searxngUrl: "",
    searxngProblem: "",
    braveKeySet: false,
  },
  status: "",
};

function searching(over: Partial<AiModelsView["webSearch"]>): AiModelsView {
  return { ...EMPTY, webSearch: { ...EMPTY.webSearch, ...over } };
}

const WITH_PROVIDER: AiModelsView = {
  ...EMPTY,
  providers: [
    {
      id: "openrouter",
      kind: "OpenAI-compatible",
      baseUrl: "https://openrouter.ai/api/v1",
      dest: "openrouter.ai",
      hasKey: true,
      state: "Not allowed yet",
      ready: false,
    },
  ],
};

const ADDED: AiModelsView = {
  ...WITH_PROVIDER,
  status: "openrouter added, still off. Allow it so Auto can use its models.",
};

/** Opens the page's Advanced disclosure and returns it. */
async function openAdvanced(): Promise<HTMLDetailsElement> {
  const summary = await screen.findByText("Advanced");
  const details = summary.closest("details") as HTMLDetailsElement;
  await userEvent.click(summary);
  expect(details.open).toBe(true);
  return details;
}

beforeEach(() => {
  vi.resetAllMocks();
  api.getAiModels.mockResolvedValue(EMPTY);
  api.stopOpenRouterSignIn.mockResolvedValue(undefined);
  api.claudePlanStatus.mockResolvedValue({ state: "missing" });
  api.claudePlanChats.mockResolvedValue({ allowed: false, chats: [] });
  api.openRouterSignInStatus.mockResolvedValue({ waiting: null });
  api.chatgptPlanStatus.mockResolvedValue({
    signedIn: false,
    allowed: false,
    email: null,
    models: [],
  });
  api.chatgptSignInStatus.mockResolvedValue({ waiting: null });
});

describe("AiModels", () => {
  it("points local models and Dynamic to the Local AI page instead of repeating them", async () => {
    render(<AiModels />);
    expect(await screen.findByText(LOCAL_NOTE)).toBeVisible();
    expect(LOCAL_NOTE).toBe("Models that run on this PC, and whether each task gets its own model, are set in Local AI.");
    expect(screen.queryByText("Dynamic")).toBeNull();
  });

  it("renders the sections with nothing set up and exposes no cap or price-limit controls", async () => {
    render(<AiModels />);
    expect(await screen.findByText("No other providers yet.")).toBeVisible();
    expect(screen.getByRole("heading", { name: "Other AI providers" })).toBeVisible();
    expect(screen.queryByRole("heading", { name: "Spend limits" })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Paid upgrades" })).toBeNull();
    expect(screen.queryByLabelText("Weekly spend cap")).toBeNull();
    expect(screen.queryByLabelText("Price limit")).toBeNull();
    await openAdvanced();
    expect(screen.getByText("No routing table yet. It builds after the first few chats.")).toBeVisible();
    expect(screen.getByRole("heading", { name: "Benched models" })).toBeVisible();
    expect(screen.queryByRole("heading", { name: "Claude (your plan)" })).toBeNull();
    expect(screen.getAllByText("Claude (your plan)")).toHaveLength(1);
  });

  it("leads with Auto and keeps web search, benched models and routing closed under Advanced", async () => {
    api.getAiModels.mockResolvedValue({
      ...WITH_PROVIDER,
      benched: [{ id: "grok", label: "Grok (xAI)", benchedAtMs: 123 }],
      tableBuiltAt: 1,
      table: [
        {
          class: "chat",
          rows: [{ model: "model-a", effort: "low", quality: 0.83, estCostUsd: null, p50LatencyMs: null, why: "fast" }],
        },
      ],
    });
    render(<AiModels />);
    expect(await screen.findByText(AUTO_NOTE)).toBeVisible();
    expect(AUTO_NOTE).toBe("Nyx Agent picks the model for you. Add your own provider only if you want to.");
    expect(screen.getByRole("listitem", { name: "openrouter" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Sign in to OpenRouter again" })).toBeVisible();
    expect(screen.getByLabelText("Provider address")).toBeVisible();
    const details = screen.getByText("Advanced").closest("details") as HTMLDetailsElement;
    expect(details.open).toBe(false);
    expect(screen.getByRole("heading", { name: "Routing table", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("heading", { name: "Web search", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("combobox", { name: "Search order", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("listitem", { name: "Grok (xAI)", hidden: true })).not.toBeVisible();
    expect(screen.getByText("model-a (low) · quality 83% · fast")).not.toBeVisible();
    expect(screen.getByText(WEB_SEARCH_NOTE)).not.toBeVisible();
    await openAdvanced();
    expect(screen.getByRole("heading", { name: "Routing table" })).toBeVisible();
    expect(screen.getByRole("combobox", { name: "Search order" })).toHaveValue("duckduckgo");
    expect(screen.getByText("model-a (low) · quality 83% · fast")).toBeVisible();
    expect(screen.getByRole("listitem", { name: "Grok (xAI)" })).toBeVisible();
    expect(api.saveWebSearch).toHaveBeenCalledTimes(0);
  });

  it("names a provider by its host with a plain on or off line, not its kind or id", async () => {
    api.getAiModels.mockResolvedValue({
      ...EMPTY,
      providers: [
        WITH_PROVIDER.providers[0],
        { ...WITH_PROVIDER.providers[0], id: "anthropic", kind: "Anthropic", dest: "api.anthropic.com", state: "Allowed", ready: true },
        { ...WITH_PROVIDER.providers[0], id: "requesty", dest: "router.requesty.ai", hasKey: false, state: "No key", ready: false },
      ],
    });
    render(<AiModels />);
    const off = await screen.findByRole("listitem", { name: "openrouter" });
    expect(within(off).getByText("openrouter.ai")).toBeVisible();
    expect(within(off).getByText("Off")).toBeVisible();
    expect(within(off).getByText("Off until you allow it.")).toBeVisible();
    expect(within(off).queryByText(/OpenAI-compatible/)).toBeNull();
    const on = screen.getByRole("listitem", { name: "anthropic" });
    expect(within(on).getByText("On")).toBeVisible();
    expect(within(on).getByText("On. Chats can go to api.anthropic.com.")).toBeVisible();
    expect(within(on).queryByRole("button", { name: /^Allow/ })).toBeNull();
    const noKey = screen.getByRole("listitem", { name: "requesty" });
    expect(within(noKey).getByText("Off. Its key is missing.")).toBeVisible();
    expect(within(noKey).queryByRole("button", { name: /^Allow/ })).toBeNull();
  });

  it("points to Advanced when a picked SearXNG server can't be used", async () => {
    api.getAiModels.mockResolvedValue(
      searching({ backend: "searxng", searxngUrl: "http://169.254.169.254", searxngProblem: "That address can't be a SearXNG server." }),
    );
    render(<AiModels />);
    expect(await screen.findByText(SEARXNG_HIDDEN)).toBeVisible();
  });

  it("keeps the key field write-only, empties it as the key leaves and saves the provider at once", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    const keyField = screen.getByLabelText("Provider API key");
    expect(keyField).toHaveAttribute("type", "password");
    expect(keyField).toHaveAttribute("autocomplete", "off");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(keyField, "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    expect(api.addAiProvider).toHaveBeenCalledWith("https://openrouter.ai/api/v1", "test-key-aaaaaaaa");
    expect(keyField).toHaveValue("");
    expect(await screen.findByText("openrouter added, still off. Allow it so Auto can use its models.")).toBeVisible();
    const row = screen.getByRole("listitem", { name: "openrouter" });
    expect(within(row).getByText("Off until you allow it.")).toBeVisible();
    expect(screen.getByLabelText("Provider address")).toHaveValue("");
    // The page never shows the key.
    expect(document.body).not.toHaveTextContent("test-key-aaaaaaaa");
  });

  it("adds a provider with no Save or Deny step", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    expect(await screen.findByRole("listitem", { name: "openrouter" })).toBeVisible();
    expect(api.addAiProvider).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Deny" })).toBeNull();
  });

  it("shows a saved provider as off until its destination is allowed, then allows it in one click", async () => {
    api.getAiModels.mockResolvedValue(WITH_PROVIDER);
    api.allowAiProvider.mockResolvedValue({
      ...WITH_PROVIDER,
      providers: [{ ...WITH_PROVIDER.providers[0], state: "Allowed", ready: true }],
      status: "Allowed. Revoke it in Settings → Permissions any time.",
    });
    render(<AiModels />);
    const row = await screen.findByRole("listitem", { name: "openrouter" });
    expect(within(row).getByText("Off until you allow it.")).toBeVisible();
    expect(screen.getByText(ALLOW_NOTE, { exact: false })).toBeVisible();
    expect(ALLOW_NOTE).toBe("Allow sends your chats and memory to that provider until you revoke it in Settings → Permissions.");
    await userEvent.click(within(row).getByRole("button", { name: "Allow openrouter.ai" }));
    expect(api.allowAiProvider).toHaveBeenCalledTimes(1);
    expect(api.allowAiProvider).toHaveBeenCalledWith("openrouter");
    expect(await screen.findByText("On. Chats can go to openrouter.ai.")).toBeVisible();
    expect(screen.getByText("Allowed. Revoke it in Settings → Permissions any time.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Deny" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow openrouter.ai" })).toBeNull();
  });

  it("never renders Spend limits or Paid upgrades gates even with extra legacy fields", async () => {
    api.getAiModels.mockResolvedValue({
      ...EMPTY,
      premium: [{ id: "g-1", label: "Use a premium model at priority speed" }],
    } as AiModelsView);
    render(<AiModels />);
    expect(await screen.findByText("No other providers yet.")).toBeVisible();
    expect(screen.queryByRole("heading", { name: "Spend limits" })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Paid upgrades" })).toBeNull();
    expect(screen.queryByLabelText("Price limit")).toBeNull();
    expect(screen.queryByRole("button", { name: "Revoke" })).toBeNull();
  });

  it("shows benched models and lets you unbench one", async () => {
    api.getAiModels.mockResolvedValue({
      ...EMPTY,
      benched: [{ id: "grok", label: "Grok (xAI)", benchedAtMs: 123 }],
    });
    api.unbenchAiModel.mockResolvedValue({
      ...EMPTY,
      benched: [],
      status: "Unbenched Grok (xAI). It is available to routing again.",
    });
    render(<AiModels />);
    await openAdvanced();
    const row = await screen.findByRole("listitem", { name: "Grok (xAI)" });
    await userEvent.click(within(row).getByRole("button", { name: "Unbench" }));
    expect(api.unbenchAiModel).toHaveBeenCalledWith("grok");
    expect(await screen.findByText("Unbenched Grok (xAI). It is available to routing again.")).toBeVisible();
  });

  it("lists the routing table with quality as a percent", async () => {
    api.getAiModels.mockResolvedValue({
      ...EMPTY,
      tableBuiltAt: 1,
      table: [
        {
          class: "chat",
          rows: [
            { model: "model-a", effort: "low", quality: 0.8, estCostUsd: null, p50LatencyMs: null, why: "fast" },
            { model: "model-b", effort: null, quality: null, estCostUsd: null, p50LatencyMs: null, why: "" },
          ],
        },
      ],
    });
    render(<AiModels />);
    await openAdvanced();
    expect(await screen.findByText("model-a (low) · quality 80% · fast")).toBeVisible();
    expect(screen.getByText("model-b · quality unscored")).toBeVisible();
  });

  it("removes a provider only after a confirm", async () => {
    api.getAiModels.mockResolvedValue(WITH_PROVIDER);
    api.removeAiProvider.mockResolvedValue({ ...EMPTY, status: "Provider removed. Its key is gone from the keyring." });
    render(<AiModels />);
    const row = await screen.findByRole("listitem", { name: "openrouter" });
    await userEvent.click(within(row).getByRole("button", { name: "Remove" }));
    expect(api.removeAiProvider).not.toHaveBeenCalled();
    const confirm = await screen.findByRole("group", { name: "Remove openrouter?" });
    await userEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
    expect(api.removeAiProvider).toHaveBeenCalledWith("openrouter");
  });

  it("shows the page title once: the Settings page already has the heading", async () => {
    const { container } = render(<AiModels />);
    // While it loads, and after.
    expect(screen.queryByRole("heading", { name: "AI models" })).toBeNull();
    await screen.findByText("No other providers yet.");
    expect(screen.queryByRole("heading", { name: "AI models" })).toBeNull();
    expect(container.querySelector("section")).toHaveAttribute("aria-label", "AI models");
  });

  it("signs in with OpenRouter: waits for the browser, then shows the saved provider", async () => {
    const card = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    api.waitOpenRouterSignIn.mockReturnValue(card.promise);
    render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    expect(await screen.findByText(OPENROUTER_WAIT)).toBeVisible();
    expect(OPENROUTER_WAIT).toBe("Waiting for OpenRouter. Finish signing in in your browser.");
    // The browser opened; the link stays at hand for a tab that was closed.
    const byHand = screen.getByRole("group", { name: "Open OpenRouter by hand" });
    expect(byHand).toHaveTextContent(OPENROUTER_REOPEN);
    expect(within(byHand).getByLabelText("OpenRouter sign-in link")).toHaveValue(SIGN_IN_URL);
    // Nothing else starts meanwhile.
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeDisabled();

    card.settle(ADDED);
    expect(await screen.findByText("openrouter added, still off. Allow it so Auto can use its models.")).toBeVisible();
    expect(screen.getByRole("listitem", { name: "openrouter" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in to OpenRouter again" })).toBeEnabled();
  });

  it("shows the sign-in link to open by hand when the browser didn't open", async () => {
    const card = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: false, why: "No browser opened" });
    api.waitOpenRouterSignIn.mockReturnValue(card.promise);
    const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    const byHand = await screen.findByRole("group", { name: "Open OpenRouter by hand" });
    expect(byHand).toHaveTextContent(`${OPENROUTER_BY_HAND} (No browser opened)`);
    expect(within(byHand).getByLabelText("OpenRouter sign-in link")).toHaveValue(SIGN_IN_URL);
    await userEvent.click(within(byHand).getByRole("button", { name: "Copy link" }));
    expect(writeText).toHaveBeenCalledWith(SIGN_IN_URL);
    expect(await screen.findByText("Link copied.")).toBeVisible();

    card.settle(ADDED);
    await screen.findByRole("listitem", { name: "openrouter" });
    expect(screen.queryByRole("group", { name: "Open OpenRouter by hand" })).toBeNull();
  });

  it("shows why a sign-in ended with no key and lets you try again", async () => {
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    api.waitOpenRouterSignIn.mockRejectedValue("OpenRouter sign-in timed out");
    render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    expect(await screen.findByText("OpenRouter sign-in timed out")).toBeVisible();
    expect(screen.queryByRole("listitem", { name: "openrouter" })).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeEnabled();
  });

  it("shows a refused start, such as Offline only, without waiting", async () => {
    api.startOpenRouterSignIn.mockRejectedValue("Offline only is on.");
    render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    expect(await screen.findByText("Offline only is on.")).toBeVisible();
    expect(api.waitOpenRouterSignIn).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeEnabled();
  });

  it("stops the sign-in when the page is left and shows nothing when it ends later", async () => {
    const card = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    api.waitOpenRouterSignIn.mockReturnValue(card.promise);
    const { unmount } = render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    await screen.findByText(OPENROUTER_WAIT);
    expect(api.stopOpenRouterSignIn).not.toHaveBeenCalled();
    unmount();
    // Leaving stops the sign-in, so no new key is bought for a page nobody sees.
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
    card.settle(ADDED);
    await card.promise;
    expect(screen.queryByText("openrouter added, still off. Allow it so Auto can use its models.")).toBeNull();
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
  });

  it("stops a sign-in on Stop signing in and says nothing was saved", async () => {
    const card = later<AiModelsView>();
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    api.waitOpenRouterSignIn.mockReturnValue(card.promise);
    api.stopOpenRouterSignIn.mockImplementation(() => {
      card.refuse("OpenRouter sign-in stopped");
      return Promise.resolve();
    });
    const { unmount } = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    expect(screen.getByRole("button", { name: "Add provider" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Sign in with OpenRouter" }));
    // A pasted key waits while the browser sign-in does, so two adds never race.
    expect(await screen.findByText(OPENROUTER_WAIT)).toBeVisible();
    expect(screen.getByRole("button", { name: "Add provider" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Stop signing in" }));
    expect(await screen.findByText(OPENROUTER_STOPPED)).toBeVisible();
    expect(OPENROUTER_STOPPED).toBe("Sign-in stopped. Nothing was saved.");
    expect(screen.queryByText(OPENROUTER_WAIT)).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Add provider" })).toBeEnabled();
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
    // The sign-in is over, so leaving stops nothing more.
    unmount();
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
  });

  it("picks up a sign-in that still waits when the page loads after a reload", async () => {
    const card = later<AiModelsView>();
    api.openRouterSignInStatus.mockResolvedValue({ waiting: { url: SIGN_IN_URL, opened: true, why: "" } });
    api.waitOpenRouterSignIn.mockReturnValue(card.promise);
    render(<AiModels />);
    expect(await screen.findByText(OPENROUTER_WAIT)).toBeVisible();
    expect(screen.getByLabelText("OpenRouter sign-in link")).toHaveValue(SIGN_IN_URL);
    // Nothing new was started: this page waits for the one that runs.
    expect(api.startOpenRouterSignIn).not.toHaveBeenCalled();
    expect(api.waitOpenRouterSignIn).toHaveBeenCalledTimes(1);
    card.settle(ADDED);
    expect(await screen.findByRole("listitem", { name: "openrouter" })).toBeVisible();
    expect(screen.getByText("openrouter added, still off. Allow it so Auto can use its models.")).toBeVisible();
  });

  it("starts no wait when a reloaded page finds no sign-in waiting", async () => {
    api.openRouterSignInStatus.mockResolvedValue({ waiting: null });
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await waitFor(() => expect(api.openRouterSignInStatus).toHaveBeenCalledTimes(1));
    expect(api.waitOpenRouterSignIn).not.toHaveBeenCalled();
    expect(screen.queryByText(OPENROUTER_WAIT)).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeEnabled();
  });

  it("keeps waiting when a click and the load-time pick-up both follow one sign-in", async () => {
    const status = later<OpenRouterSignInStatus>();
    const waits: Array<ReturnType<typeof later<AiModelsView>>> = [];
    api.openRouterSignInStatus.mockReturnValue(status.promise);
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    // As in the shell: a newer wait ends the older one with WAITED_ELSEWHERE.
    api.waitOpenRouterSignIn.mockImplementation(() => {
      waits.at(-1)?.refuse("This sign-in moved to a newer page.");
      const next = later<AiModelsView>();
      waits.push(next);
      return next.promise;
    });
    const { unmount } = render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    status.settle({ waiting: { url: SIGN_IN_URL, opened: true, why: "" } });
    await waitFor(() => expect(waits).toHaveLength(2));
    // The older wait's end leaves the newer one's waiting line and Stop.
    expect(await screen.findByText(OPENROUTER_WAIT)).toBeVisible();
    expect(screen.getByRole("button", { name: "Stop signing in" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeDisabled();
    unmount();
    expect(api.stopOpenRouterSignIn).toHaveBeenCalledTimes(1);
  });

  it("picks a waiting sign-in up once under StrictMode", async () => {
    api.openRouterSignInStatus.mockResolvedValue({ waiting: { url: SIGN_IN_URL, opened: true, why: "" } });
    api.waitOpenRouterSignIn.mockReturnValue(new Promise<AiModelsView>(() => undefined));
    render(
      <StrictMode>
        <AiModels />
      </StrictMode>,
    );
    expect(await screen.findByText(OPENROUTER_WAIT)).toBeVisible();
    expect(api.waitOpenRouterSignIn).toHaveBeenCalledTimes(1);
  });

  it("ends quietly when a newer page took the sign-in over", async () => {
    api.startOpenRouterSignIn.mockResolvedValue({ url: SIGN_IN_URL, opened: true, why: "" });
    api.waitOpenRouterSignIn.mockRejectedValue("This sign-in moved to a newer page.");
    render(<AiModels />);
    await userEvent.click(await screen.findByRole("button", { name: "Sign in with OpenRouter" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Sign in with OpenRouter" })).toBeEnabled());
    expect(screen.queryByText("This sign-in moved to a newer page.")).toBeNull();
    expect(screen.queryByText(OPENROUTER_WAIT)).toBeNull();
  });

  it("leaving after an add sends nothing more", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    const { unmount } = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    await screen.findByRole("listitem", { name: "openrouter" });
    unmount();
    expect(api.addAiProvider).toHaveBeenCalledTimes(1);
    expect(api.removeAiProvider).not.toHaveBeenCalled();
    expect(api.stopOpenRouterSignIn).not.toHaveBeenCalled();
  });

  it("an add that ends after the page was left sends nothing more", async () => {
    let arrive: (view: AiModelsView) => void = () => undefined;
    const pending = new Promise<AiModelsView>((resolve) => {
      arrive = resolve;
    });
    api.addAiProvider.mockReturnValue(pending);
    const { unmount } = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    unmount();
    arrive(ADDED);
    await pending;
    expect(api.addAiProvider).toHaveBeenCalledTimes(1);
    expect(api.removeAiProvider).not.toHaveBeenCalled();
  });

  it("calls Add provider once per click and nothing on a page left untouched", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    const first = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    first.unmount();
    expect(api.addAiProvider).not.toHaveBeenCalled();

    const second = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    await screen.findByText("openrouter added, still off. Allow it so Auto can use its models.");
    second.unmount();
    expect(api.addAiProvider).toHaveBeenCalledTimes(1);
  });

  it("shows a key the keyring could not take as an error and keeps the address", async () => {
    api.addAiProvider.mockRejectedValue("The keyring isn't available, so the key wasn't saved.");
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    const said = await screen.findByText("The keyring isn't available, so the key wasn't saved.");
    expect(said).toHaveClass("status--error");
    expect(screen.getByLabelText("Provider address")).toHaveValue("https://openrouter.ai/api/v1");
    expect(screen.getByLabelText("Provider API key")).toHaveValue("");
  });

  describe("web search", () => {
    it("picks free DuckDuckGo Lite by default and shows no URL or key field", async () => {
      render(<AiModels />);
      await openAdvanced();
      expect(await screen.findByText(WEB_SEARCH_NOTE)).toBeVisible();
      expect(WEB_SEARCH_NOTE).toBe(
        "Direct providers use their own built-in web search first (xAI Grok web/X search, Claude web search, OpenAI Responses search, and Gemini Google Search). OpenRouter and local models use this free keyless chain by default (DuckDuckGo, then Brave, Startpage, Mojeek, Bing, public SearXNG).",
      );
      expect(screen.getByLabelText("Search order")).toHaveValue("duckduckgo");
      expect(screen.getByRole("option", { name: "DuckDuckGo Lite (free, no key)" })).toBeInTheDocument();
      expect(screen.queryByLabelText("SearXNG URL")).toBeNull();
      expect(screen.queryByLabelText("Brave API key")).toBeNull();
    });

    it("saves SearXNG when picked and then shows its URL field", async () => {
      api.saveWebSearch.mockResolvedValue({ ...searching({ backend: "searxng" }), status: "Saved." });
      render(<AiModels />);
      await openAdvanced();
      await userEvent.selectOptions(await screen.findByLabelText("Search order"), "searxng");
      expect(api.saveWebSearch).toHaveBeenCalledWith("searxng", "");
      expect(await screen.findByLabelText("SearXNG URL")).toHaveValue("");
      expect(screen.getByText(SEARXNG_NOTE)).toBeVisible();
      expect(screen.getByText("Saved.")).toBeVisible();
    });

    it("saves the SearXNG URL trimmed, on Enter", async () => {
      api.getAiModels.mockResolvedValue(searching({ backend: "searxng" }));
      api.saveWebSearch.mockResolvedValue({
        ...searching({ backend: "searxng", searxngUrl: "https://searx.example" }),
        status: "Saved.",
      });
      render(<AiModels />);
      await openAdvanced();
      const field = await screen.findByLabelText("SearXNG URL");
      expect(screen.getByRole("button", { name: "Save URL" })).toBeDisabled();
      await userEvent.type(field, "  https://searx.example  {Enter}");
      expect(api.saveWebSearch).toHaveBeenCalledWith("searxng", "https://searx.example");
      await waitFor(() => expect(field).toHaveValue("https://searx.example"));
      expect(screen.getByRole("button", { name: "Save URL" })).toBeDisabled();
    });

    it("shows why a SearXNG URL wasn't saved", async () => {
      api.getAiModels.mockResolvedValue(searching({ backend: "searxng" }));
      api.saveWebSearch.mockRejectedValue("SearXNG URL must start with http:// or https://.");
      render(<AiModels />);
      await openAdvanced();
      await userEvent.type(await screen.findByLabelText("SearXNG URL"), "searx.example");
      await userEvent.click(screen.getByRole("button", { name: "Save URL" }));
      expect(await screen.findByText("SearXNG URL must start with http:// or https://.")).toHaveClass("status--error");
      expect(screen.getByLabelText("SearXNG URL")).toHaveValue("searx.example");
    });

    it("lets you pick SearXNG with an old unusable URL and shows why it won't work", async () => {
      api.getAiModels.mockResolvedValue(searching({ searxngUrl: "http://169.254.169.254" }));
      api.saveWebSearch.mockResolvedValue({
        ...searching({
          backend: "searxng",
          searxngUrl: "http://169.254.169.254",
          searxngProblem: "That address can't be a SearXNG server. Use its name or a plain IP address, like http://192.168.1.5:8888.",
        }),
        status: "Saved.",
      });
      render(<AiModels />);
      await openAdvanced();
      await userEvent.selectOptions(await screen.findByLabelText("Search order"), "searxng");
      expect(api.saveWebSearch).toHaveBeenCalledWith("searxng", "http://169.254.169.254");
      expect(await screen.findByText("That address can't be a SearXNG server. Use its name or a plain IP address, like http://192.168.1.5:8888.")).toHaveClass("warn");
      expect(screen.getByLabelText("SearXNG URL")).toHaveValue("http://169.254.169.254");
      expect(screen.getByLabelText("SearXNG URL")).toBeEnabled();
    });

    it("closes the Remove key confirm when the backend changes", async () => {
      api.getAiModels.mockResolvedValue(searching({ backend: "brave", braveKeySet: true }));
      api.saveWebSearch
        .mockResolvedValueOnce({ ...searching({ backend: "duckduckgo", braveKeySet: true }), status: "Saved." })
        .mockResolvedValueOnce({ ...searching({ backend: "brave", braveKeySet: true }), status: "Saved." });
      render(<AiModels />);
      await openAdvanced();
      await userEvent.click(await screen.findByRole("button", { name: "Remove key" }));
      expect(screen.getByRole("group", { name: "Remove the Brave Search key?" })).toBeVisible();
      await userEvent.selectOptions(screen.getByLabelText("Search order"), "duckduckgo");
      await waitFor(() => expect(screen.queryByLabelText("Brave API key")).toBeNull());
      await userEvent.selectOptions(screen.getByLabelText("Search order"), "brave");
      expect(await screen.findByLabelText("Brave API key")).toBeVisible();
      expect(screen.queryByRole("group", { name: "Remove the Brave Search key?" })).toBeNull();
      expect(api.saveBraveKey).not.toHaveBeenCalled();
    });

    it("sends the Brave key only to saveBraveKey and empties the field", async () => {
      api.getAiModels.mockResolvedValue(searching({ backend: "brave" }));
      api.saveBraveKey.mockResolvedValue({ ...searching({ backend: "brave", braveKeySet: true }), status: "Brave search key saved." });
      render(<AiModels />);
      await openAdvanced();
      const field = await screen.findByLabelText("Brave API key");
      expect(field).toHaveAttribute("type", "password");
      expect(screen.getByText(BRAVE_UNSET)).toBeVisible();
      expect(screen.getByRole("button", { name: "Save key" })).toBeDisabled();
      await userEvent.type(field, "sk-abcdefghijklmnopqrstuv");
      await userEvent.click(screen.getByRole("button", { name: "Save key" }));
      expect(api.saveBraveKey).toHaveBeenCalledWith("sk-abcdefghijklmnopqrstuv");
      expect(api.saveWebSearch).not.toHaveBeenCalled();
      expect(field).toHaveValue("");
      expect(await screen.findByText(BRAVE_SET)).toBeVisible();
      expect(screen.getByText("Brave search key saved.")).toBeVisible();
    });

    it("removes a saved Brave key only after a confirm, never on Enter", async () => {
      api.getAiModels.mockResolvedValue(searching({ backend: "brave", braveKeySet: true }));
      api.saveBraveKey.mockResolvedValue({ ...searching({ backend: "brave" }), status: "Brave search key cleared." });
      render(<AiModels />);
      await openAdvanced();
      await userEvent.type(await screen.findByLabelText("Brave API key"), "{Enter}");
      expect(api.saveBraveKey).not.toHaveBeenCalled();
      await userEvent.click(screen.getByRole("button", { name: "Remove key" }));
      expect(api.saveBraveKey).not.toHaveBeenCalled();
      await userEvent.click(screen.getByRole("button", { name: "Remove" }));
      expect(api.saveBraveKey).toHaveBeenCalledWith("");
      expect(await screen.findByText(BRAVE_UNSET)).toBeVisible();
      expect(screen.queryByRole("button", { name: "Remove key" })).toBeNull();
    });

    it("keeps OpenRouter native web search unchecked by default with cost disclosure and toggles on opt-in", async () => {
      api.getAiModels.mockResolvedValue(searching({ openrouterWebSearch: false }));
      api.saveWebSearch.mockResolvedValue({
        ...searching({ openrouterWebSearch: true }),
        status: "Saved.",
      });
      render(<AiModels />);
      await openAdvanced();
      const box = await screen.findByLabelText("OpenRouter native web search");
      expect(box).not.toBeChecked();
      expect(screen.getByText(OPENROUTER_WEB_OPT_IN_NOTE)).toBeVisible();
      expect(screen.getByText(/\$0\.005 per search \+ \$0\.0125 per result/)).toBeVisible();
      await userEvent.click(box);
      expect(api.saveWebSearch).toHaveBeenCalledWith("duckduckgo", "", true);
      expect(await screen.findByLabelText("OpenRouter native web search")).toBeChecked();
    });
  });

  it("shows a loading status before view resolves", () => {
    api.getAiModels.mockReturnValue(new Promise(() => {}));
    render(<AiModels />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading AI models…");
  });

  it("recovers from an initial load failure with Try again", async () => {
    api.getAiModels.mockRejectedValueOnce("Keyring locked");
    api.getAiModels.mockResolvedValueOnce(EMPTY);
    render(<AiModels />);
    expect(await screen.findByText("Keyring locked")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("No other providers yet.")).toBeVisible();
    expect(api.getAiModels).toHaveBeenCalledTimes(2);
  });

  it("submits Add provider on Enter in the API key field", async () => {
    api.getAiModels.mockResolvedValue(EMPTY);
    api.addAiProvider.mockResolvedValue({ ...EMPTY, status: "Added openrouter." });
    render(<AiModels />);
    await userEvent.type(await screen.findByLabelText("Provider address"), "https://openrouter.ai/api/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "sk-or-test{Enter}");
    expect(api.addAiProvider).toHaveBeenCalledWith("https://openrouter.ai/api/v1", "sk-or-test");
    expect(await screen.findByText("Added openrouter.")).toBeVisible();
  });
});
