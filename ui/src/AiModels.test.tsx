import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AiModelsView, ClaudePlan, OpenRouterSignInStatus } from "./api";
import { DISCONNECTED } from "./features/openrouter/fixtures";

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
  CLOUD_RECHECK_MS,
  type CloudModelRow,
  LOCAL_NOTE,
  OPENROUTER_WEB_OPT_IN_NOTE,
  SEARXNG_HIDDEN,
  SEARXNG_NOTE,
  WEB_SEARCH_NOTE,
} from "./AiModels";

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
  openrouter: DISCONNECTED,
  status: "",
};

function searching(over: Partial<AiModelsView["webSearch"]>): AiModelsView {
  return { ...EMPTY, webSearch: { ...EMPTY.webSearch, ...over } };
}

const WITH_PROVIDER: AiModelsView = {
  ...EMPTY,
  providers: [
    {
      id: "mistral",
      kind: "OpenAI-compatible",
      baseUrl: "https://api.mistral.ai/v1",
      dest: "api.mistral.ai",
      hasKey: true,
      state: "Not allowed yet",
      ready: false,
    },
  ],
};

const ADDED: AiModelsView = {
  ...WITH_PROVIDER,
  status: "mistral added, still off. Allow it so Auto can use its models.",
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
  api.openRouterSignInStatus.mockResolvedValue({ waiting: null, code: null });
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
    expect(screen.getByRole("listitem", { name: "mistral" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Connect OpenRouter" })).toBeVisible();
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
    const off = await screen.findByRole("listitem", { name: "mistral" });
    expect(within(off).getByText("api.mistral.ai")).toBeVisible();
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
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(keyField, "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    expect(api.addAiProvider).toHaveBeenCalledWith("https://api.mistral.ai/v1", "test-key-aaaaaaaa");
    expect(keyField).toHaveValue("");
    expect(await screen.findByText("mistral added, still off. Allow it so Auto can use its models.")).toBeVisible();
    const row = screen.getByRole("listitem", { name: "mistral" });
    expect(within(row).getByText("Off until you allow it.")).toBeVisible();
    expect(screen.getByLabelText("Provider address")).toHaveValue("");
    // The page never shows the key.
    expect(document.body).not.toHaveTextContent("test-key-aaaaaaaa");
  });

  it("adds a provider with no Save or Deny step", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    expect(await screen.findByRole("listitem", { name: "mistral" })).toBeVisible();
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
    const row = await screen.findByRole("listitem", { name: "mistral" });
    expect(within(row).getByText("Off until you allow it.")).toBeVisible();
    expect(screen.getByText(ALLOW_NOTE, { exact: false })).toBeVisible();
    expect(ALLOW_NOTE).toBe("Allow sends your chats and memory to that provider until you revoke it in Settings → Permissions.");
    await userEvent.click(within(row).getByRole("button", { name: "Allow api.mistral.ai" }));
    expect(api.allowAiProvider).toHaveBeenCalledTimes(1);
    expect(api.allowAiProvider).toHaveBeenCalledWith("mistral");
    expect(await screen.findByText("On. Chats can go to api.mistral.ai.")).toBeVisible();
    expect(screen.getByText("Allowed. Revoke it in Settings → Permissions any time.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Deny" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow api.mistral.ai" })).toBeNull();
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

  it("keeps OpenRouter in its own section, never in the list of other providers", async () => {
    api.getAiModels.mockResolvedValue({
      ...WITH_PROVIDER,
      providers: [{ ...WITH_PROVIDER.providers[0], id: "openrouter", dest: "openrouter.ai", ready: true }],
      openrouter: { ...DISCONNECTED, connection: "connected", freeModels: 21 },
    });
    render(<AiModels />);
    expect(await screen.findByRole("region", { name: "OpenRouter" })).toHaveTextContent("21 free models are ready.");
    expect(screen.queryByRole("listitem", { name: "openrouter" })).toBeNull();
    expect(screen.getByText("No other providers yet.")).toBeVisible();
  });

  it("removes a provider only after a confirm", async () => {
    api.getAiModels.mockResolvedValue(WITH_PROVIDER);
    api.removeAiProvider.mockResolvedValue({ ...EMPTY, status: "Provider removed. Its key is gone from the keyring." });
    render(<AiModels />);
    const row = await screen.findByRole("listitem", { name: "mistral" });
    await userEvent.click(within(row).getByRole("button", { name: "Remove" }));
    expect(api.removeAiProvider).not.toHaveBeenCalled();
    const confirm = await screen.findByRole("group", { name: "Remove mistral?" });
    await userEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
    expect(api.removeAiProvider).toHaveBeenCalledWith("mistral");
  });

  it("shows the page title once: the Settings page already has the heading", async () => {
    const { container } = render(<AiModels />);
    // While it loads, and after.
    expect(screen.queryByRole("heading", { name: "AI models" })).toBeNull();
    await screen.findByText("No other providers yet.");
    expect(screen.queryByRole("heading", { name: "AI models" })).toBeNull();
    expect(container.querySelector("section")).toHaveAttribute("aria-label", "AI models");
  });

  it("leaving after an add sends nothing more", async () => {
    api.addAiProvider.mockResolvedValue(ADDED);
    const { unmount } = render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    await screen.findByRole("listitem", { name: "mistral" });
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
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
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
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    await screen.findByText("mistral added, still off. Allow it so Auto can use its models.");
    second.unmount();
    expect(api.addAiProvider).toHaveBeenCalledTimes(1);
  });

  it("shows a key the keyring could not take as an error and keeps the address", async () => {
    api.addAiProvider.mockRejectedValue("The keyring isn't available, so the key wasn't saved.");
    render(<AiModels />);
    await screen.findByText("No other providers yet.");
    await userEvent.type(screen.getByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "test-key-aaaaaaaa");
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    const said = await screen.findByText("The keyring isn't available, so the key wasn't saved.");
    expect(said).toHaveClass("status--error");
    expect(screen.getByLabelText("Provider address")).toHaveValue("https://api.mistral.ai/v1");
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
    await userEvent.type(await screen.findByLabelText("Provider address"), "https://api.mistral.ai/v1");
    await userEvent.type(screen.getByLabelText("Provider API key"), "sk-or-test{Enter}");
    expect(api.addAiProvider).toHaveBeenCalledWith("https://api.mistral.ai/v1", "sk-or-test");
    expect(await screen.findByText("Added openrouter.")).toBeVisible();
  });
});

describe("Cloud models", () => {
  const rates = (input: number, cached: number, output: number) => ({ input, cached, output });
  const GROK5: CloudModelRow = {
    id: "grok-5-beta",
    name: "Grok 5 (beta)",
    state: "available",
    reason: "",
    context: 576_000,
    efforts: ["low", "medium", "high", "max"],
    prices: { rates: rates(2, 0.2, 6), longRates: rates(4, 0.4, 12), longThreshold: 256_000 },
    priceSource: "list",
    betaPrices: { rates: rates(1, 0.1, 3), longRates: rates(2, 0.2, 6), longThreshold: 256_000 },
  };
  const GROK47: CloudModelRow = {
    id: "grok-4.7",
    name: "Grok 4.7",
    state: "available",
    reason: "",
    context: 500_000,
    efforts: ["low", "medium", "high", "xhigh"],
    prices: { rates: rates(2, 0.5, 6), longRates: rates(4, 1, 12), longThreshold: 200_000 },
    priceSource: "account",
    betaPrices: null,
  };
  const withCloud = (...cloudModels: CloudModelRow[]) => ({ ...EMPTY, cloudModels });

  async function show(...rows: CloudModelRow[]): Promise<HTMLElement> {
    api.getAiModels.mockResolvedValue(withCloud(...rows));
    render(<AiModels />);
    const details = await openAdvanced();
    return within(details).getByRole("list", { name: "Cloud models" });
  }

  it("shows an available Grok 5 with its window, levels, list and beta prices", async () => {
    const list = await show(GROK5, GROK47);
    const row = within(list).getByRole("listitem", { name: "Grok 5 (beta)" });
    expect(row).not.toHaveAttribute("aria-disabled");
    for (const text of [
      "Available",
      "576k context",
      "Reasoning: low, medium, high, max",
      "List price",
      "$2.00 input · $0.20 cached · $6.00 output",
      "256k+ prompt: $4.00 input · $0.40 cached · $12.00 output",
      "Beta price, 50% off list",
      "$1.00 input · $0.10 cached · $3.00 output",
      "256k+ prompt: $2.00 input · $0.20 cached · $6.00 output",
    ]) {
      expect(within(row).getByText(text)).toBeVisible();
    }
    const other = within(list).getByRole("listitem", { name: "Grok 4.7" });
    expect(within(other).getByText("From your xAI account")).toBeVisible();
    expect(within(other).getByText("200k+ prompt: $4.00 input · $1.00 cached · $12.00 output")).toBeVisible();
    expect(within(other).queryByText("Beta price, 50% off list")).toBeNull();
    expect(list.querySelectorAll("button, input, select")).toHaveLength(0);
  });

  it("disables Grok 5 with a plain reason and raises no alert when the account lacks it", async () => {
    const list = await show({ ...GROK5, state: "unavailable", reason: "Grok 5 beta isn't available on this account." });
    const row = within(list).getByRole("listitem", { name: "Grok 5 (beta)" });
    expect(row).toHaveAttribute("aria-disabled", "true");
    expect(within(row).getByText("Not available")).toBeVisible();
    expect(within(row).getByText("Grok 5 beta isn't available on this account.")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("asks a signed-out user to sign in", async () => {
    const list = await show({ ...GROK5, state: "signed_out", reason: "Sign in with Grok to check Grok 5 access." });
    expect(within(list).getByText("Not signed in")).toBeVisible();
    expect(within(list).getByText("Sign in with Grok to check Grok 5 access.")).toBeVisible();
  });

  it("says Checking… without blocking and fills in once the listing loads", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const list = await show({ ...GROK5, state: "checking" });
      expect(within(list).getByText("Checking…")).toBeVisible();
      expect(screen.getByLabelText("Provider address")).toBeEnabled();
      api.getAiModels.mockResolvedValue(withCloud(GROK5));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOUD_RECHECK_MS);
      });
      expect(within(list).getByText("Available")).toBeVisible();
      expect(api.getAiModels).toHaveBeenCalledTimes(2);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOUD_RECHECK_MS * 3);
      });
      expect(api.getAiModels).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });
});
