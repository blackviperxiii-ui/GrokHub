import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  LocalAiConfig,
  LocalAiView,
  LocalDrafterEvent,
  LocalEngineEvent,
  LocalFileRow,
  LocalModelLoadEvent,
  LocalModelRow,
  LocalStatus,
} from "./api";

const api = vi.hoisted(() => ({
  getLocalAi: vi.fn<() => Promise<LocalAiView>>(),
  rescanLocalAi: vi.fn<() => Promise<LocalAiView>>(),
  saveLocalAi: vi.fn<(config: LocalAiConfig) => Promise<LocalAiView>>(),
  resetLocalAi: vi.fn<() => Promise<LocalAiView>>(),
  checkModelFile: vi.fn<(path: string) => Promise<LocalFileRow>>(),
  runLocalSpeedTest: vi.fn<() => Promise<string>>(),
  compareLocalEngines: vi.fn<() => Promise<string>>(),
  setLocalKeepLoaded: vi.fn<(on: boolean) => Promise<LocalAiView>>(),
  setLocalPreferred: vi.fn<(preferred: string) => Promise<LocalAiView>>(),
  setLocalDynamic: vi.fn<(on: boolean) => Promise<LocalAiView>>(),
  setPromptTidy: vi.fn<(on: boolean) => Promise<LocalAiView>>(),
  setLocalUse: vi.fn<(on: boolean) => Promise<LocalAiView>>(),
  unloadLocalModel: vi.fn<() => Promise<LocalAiView>>(),
  startLocalEngineDownload: vi.fn(),
  cancelLocalEngineDownload: vi.fn(),
  startLocalDrafterDownload: vi.fn(),
  cancelLocalDrafterDownload: vi.fn(),
  onLocalEngineEvent: vi.fn(async (cb: (event: LocalEngineEvent) => void) => {
    engineEvents.push(cb);
    return () => undefined;
  }),
  onLocalDrafterEvent: vi.fn(async (cb: (event: LocalDrafterEvent) => void) => {
    drafterEvents.push(cb);
    return () => undefined;
  }),
  onLocalModelLoad: vi.fn<(cb: (event: LocalModelLoadEvent) => void) => Promise<() => void>>(),
}));

/** The listeners the panel registered, so a test can play a backend event. */
const engineEvents = vi.hoisted(() => [] as ((event: LocalEngineEvent) => void)[]);
const drafterEvents = vi.hoisted(() => [] as ((event: LocalDrafterEvent) => void)[]);
const modelLoadEvents = vi.hoisted(() => [] as ((event: LocalModelLoadEvent) => void)[]);
/** How many times a registered model-load listener received an event. */
const modelLoadDeliveries = vi.hoisted(() => ({ count: 0 }));

/**
 * Stand-in for the Tauri event subscription: records the listener, counts each
 * delivery to it, and drops it again when the returned unlisten runs.
 */
async function trackModelLoadListener(cb: (event: LocalModelLoadEvent) => void) {
  const listener = (event: LocalModelLoadEvent) => {
    modelLoadDeliveries.count += 1;
    cb(event);
  };
  modelLoadEvents.push(listener);
  return () => {
    const at = modelLoadEvents.indexOf(listener);
    if (at >= 0) modelLoadEvents.splice(at, 1);
  };
}

function engineEvent(event: LocalEngineEvent) {
  act(() => {
    for (const cb of engineEvents) cb(event);
  });
}

function drafterEvent(event: LocalDrafterEvent) {
  act(() => {
    for (const cb of drafterEvents) cb(event);
  });
}

function modelLoadEvent(event: LocalModelLoadEvent) {
  act(() => {
    for (const cb of modelLoadEvents) cb(event);
  });
}

vi.mock("./api", () => api);
const applyMemoryFix = vi.hoisted(() => vi.fn<(fix: string) => Promise<LocalAiView>>());
vi.mock("./features/memory-fix/memoryFixApi", () => ({ applyMemoryFix }));
// Download models, voice routing and the wake word have their own tests.
vi.mock("./ModelLibrary", () => ({ ModelLibrary: () => null }));
vi.mock("./VoiceRouteSettings", () => ({ VoiceRouteSettings: () => null }));
vi.mock("./features/route-mode/RouteModeDial", () => ({ RouteModeDial: () => null }));
vi.mock("./WakeWordSettings", () => ({ WakeWordSettings: () => null }));

import {
  ABLITERATED_NOTICE,
  LocalAi,
  MODEL_NOTICE,
  RESET_ADVANCED_QUESTION,
  resetLocalAiViewCache,
} from "./LocalAi";
import { PRODUCT_NAME } from "./brand";

// Catalog ids as `local_setup` names them (every build is abliterated).
const IDS: Record<string, string> = {
  "Hermes 4.3 36B": "hermes-4.3-36b-heretic-i1-iq4_xs",
  "Muse Glimmer 1.5 30B": "muse-glimmer-1.5-30b-q4_k",
  "Gemma 4 26B-A4B": "gemma-4-26b-a4b-it-abliterated-q4_k",
  "Gemma 4 E4B": "gemma-4-e4b-it-abliterated-q4_k",
  "Gemma 4 E2B": "gemma-4-e2b-it-abliterated-q4_k",
};

/** A Gemma 4 E2B drafter offer for the E4B target, as the backend words it. */
const GEMMA_OFFER = {
  id: "gemma-4-e2b-it-abliterated-q4_k",
  name: "Gemma 4 E2B",
  sizeLabel: "3.2 GB",
  line: "Optional: Gemma 4 E2B can draft replies for Gemma 4 E4B, which can make them faster on some machines. Nyx Agent only downloads it if you ask, and keeps it only if the speed test finds it helps.",
  button: "Install and run draft model (3.2 GB)",
  targetId: "gemma-4-e4b-it-abliterated-q4_k",
  targetName: "Gemma 4 E4B",
};

const GEMMA_PROGRESS = {
  id: "gemma-4-e2b-it-abliterated-q4_k",
  done: 1_200_000_000,
  total: 3_200_000_000,
  verifying: false,
  line: "Downloading Gemma 4 E2B: 1.2 of 3.2 GB",
};

function model(
  name: string,
  bucket: LocalModelRow["bucket"],
  reason: string,
  over: Partial<LocalModelRow> = {},
): LocalModelRow {
  return {
    id: IDS[name],
    name,
    size: "5 GB",
    quant: "Q4_K_M",
    ctx: 8192,
    tokS: "about 40 tok/s",
    license: "Apache-2.0",
    badges: [],
    uncensored: true,
    bucket,
    reason,
    preselected: false,
    optional: name === "Muse Glimmer 1.5 30B",
    ...over,
  };
}

function config(over: Partial<LocalAiConfig> = {}): LocalAiConfig {
  return {
    pauseForGames: true,
    useIdleTime: true,
    throttleOnBattery: true,
    autoSwitchTooSlow: false,
    manual: {
      ngl: null,
      ctx: null,
      threads: null,
      kv: "auto",
      idleMinutes: 10,
      neverUnload: false,
      allowApps: [],
      denyApps: [],
    },
    ownFiles: [],
    noticeSeen: [],
    preferredModel: "",
    ...over,
  };
}

function missingEngine(): LocalAiView["engine"] {
  return {
    state: "missing",
    version: "b11602",
    sizeLabel: "32 MB",
    hint: "llama.cpp b11602 · 32 MB · from github.com",
    button: "Get engine b11602 (32 MB)",
    progress: null,
    error: null,
  };
}

const LOCAL_ON =
  "On. While the model is loaded, small background jobs run on this computer, and chats use it when you're offline or the cloud can't answer.";
const LOCAL_OFF = "Off. Nothing runs on the on-device model.";
const TIDY_LOCAL_OFF = "Off while Local AI is off. Turn on Use Local AI on this computer first.";

const READY: LocalAiView["engine"] = {
  state: "ready",
  version: "b11602",
  sizeLabel: "",
  hint: "llama-server is ready at /home/user/.config/Loadout/bin/llama-server",
  button: "",
  progress: null,
  error: null,
};

function view(
  models: LocalModelRow[],
  status: Partial<LocalStatus>,
  over: Partial<LocalAiView> = {},
): LocalAiView {
  const pre = models.find((m) => m.preselected);
  return {
    config: config(),
    status: {
      tier: "T2",
      model: pre?.name ?? "",
      state: "Normal",
      reason: "normal use",
      tokS: "about 40 tok/s",
      memory: "8 GB of GPU memory",
      ...status,
    },
    picker: { models, onThisPc: [], selected: pre?.id ?? "" },
    limits: [],
    maxThreads: 16,
    engine: missingEngine(),
    draftOffer: null,
    draftOffers: [],
    draftProgress: null,
    running: {
      lines: ["Running now: nothing. The model loads with the next reply."],
      loaded: false,
      keptLoaded: false,
      dynamic: true,
      dynamicHint: "On: each task runs on the model on disk that's best at it.",
    },
    localUse: { on: true, hint: LOCAL_ON },
    tidy: { on: false, available: true, hint: "Off. Your messages go to the model exactly as you type them." },
    modelChoices: models
      .filter((m) => m.bucket !== "wontFit")
      .map((m) => ({ id: m.id, name: m.name })),
    forcedLabel: null,
    loadError: null,
    loadingModel: false,
    ...over,
  };
}

/** The five machines the card names, as the shell scores them. */
const PROFILES: Record<string, LocalAiView> = {
  "T1 laptop": view(
    [
      model("Gemma 4 E2B", "ok", "Fits in 4 GB of spare RAM, about 7 tok/s.", {
        preselected: true,
      }),
      model(
        "Gemma 4 E4B",
        "slow",
        "Needs 6 GB of spare RAM; this PC has 4 GB, so it may be slow.",
      ),
      model("Hermes 4.3 36B", "wontFit", "Needs 20.6 GB of memory; this PC has 6 GB."),
      model("Muse Glimmer 1.5 30B", "wontFit", "Needs 16.6 GB of memory; this PC has 6 GB."),
      model("Gemma 4 26B-A4B", "wontFit", "Needs 17 GB of memory; this PC has 6 GB."),
    ],
    { tier: "T1", memory: "4 GB of spare RAM" },
  ),
  "8 GB GPU": view(
    [
      model("Gemma 4 E4B", "fast", "Fits in 8 GB of GPU memory, about 40 tok/s.", {
        preselected: true,
      }),
      model("Gemma 4 E2B", "fast", "Fits in 8 GB of GPU memory, about 60 tok/s."),
      model(
        "Gemma 4 26B-A4B",
        "slow",
        "Needs 10 GB of GPU memory; this PC has 8 GB, so part of it runs on the CPU and it may be slow.",
      ),
    ],
    { tier: "T2" },
  ),
  "16 GB GPU": view(
    [
      model("Gemma 4 E4B", "fast", "Fits in 15.9 GB of GPU memory, about 45 tok/s.", {
        preselected: true,
      }),
      model("Gemma 4 26B-A4B", "fast", "Fits in 15.9 GB of GPU memory, about 60 tok/s."),
      model(
        "Muse Glimmer 1.5 30B",
        "slow",
        "Needs 22 GB of GPU memory; this PC has 15.9 GB, so part of it runs on the CPU and it may be slow.",
      ),
    ],
    { tier: "T3", memory: "15.9 GB of GPU memory" },
  ),
  "24 GB GPU": view(
    [
      model("Gemma 4 E4B", "fast", "Fits in 24 GB of GPU memory, about 45 tok/s.", {
        preselected: true,
      }),
      model("Gemma 4 26B-A4B", "fast", "Fits in 24 GB of GPU memory, about 35 tok/s."),
      model(
        "Muse Glimmer 1.5 30B",
        "fast",
        "Fits in 24 GB of GPU memory, about 40 tok/s. Optional: GrokHub never picks it for you.",
      ),
    ],
    { tier: "T4", memory: "24 GB of GPU memory" },
  ),
  "Apple 16 GB": view(
    [
      model(
        "Gemma 4 E4B",
        "fast",
        "Fits in 11.2 GB of unified memory, about 30 tok/s.",
        { preselected: true },
      ),
      model("Gemma 4 E2B", "fast", "Fits in 11.2 GB of unified memory, about 35 tok/s."),
      model(
        "Gemma 4 26B-A4B",
        "slow",
        "Needs 14 GB of unified memory; this PC has 11.2 GB, so it may be slow.",
      ),
      model("Hermes 4.3 36B", "wontFit", "Needs 20.6 GB of memory; this PC has 14 GB."),
    ],
    { tier: "T2", memory: "11.2 GB of unified memory" },
  ),
};

async function openAdvanced() {
  await userEvent.click(await screen.findByText("Advanced"));
}

/** The names in the Added model files list, or [] when it isn't shown. */
function added(): string[] {
  const list = screen.queryByRole("list", { name: "Added model files" });
  if (!list) return [];
  return within(list)
    .getAllByRole("listitem")
    .map((li) => li.getAttribute("aria-label") ?? "");
}

describe("LocalAi", () => {
  beforeEach(() => {
    resetLocalAiViewCache();
    for (const fn of Object.values(api)) fn.mockReset();
    engineEvents.length = 0;
    drafterEvents.length = 0;
    modelLoadEvents.length = 0;
    modelLoadDeliveries.count = 0;
    api.onLocalModelLoad.mockImplementation(trackModelLoadListener);
  });

  // Auto is the default; the Local model selector lists installed choices.
  it.each([
    ["T1 laptop", "Gemma 4 E2B"],
    ["8 GB GPU", "Gemma 4 E4B"],
    ["16 GB GPU", "Gemma 4 E4B"],
    ["24 GB GPU", "Gemma 4 E4B"],
    ["Apple 16 GB", "Gemma 4 E4B"],
  ] as const)("%s shows Auto's pick, %s, and defaults the selector to Auto", async (profile, pick) => {
    const v = PROFILES[profile];
    api.getLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();
    expect(document.querySelector(".local-status")).toHaveTextContent(` · ${pick} · `);
    expect(screen.queryAllByRole("radio")).toEqual([]);
    expect(screen.queryByRole("button", { name: "Manual" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Local AI mode" })).toBeNull();
    expect(screen.queryByText("Show all")).toBeNull();
    for (const row of v.picker.models) {
      expect(screen.queryByRole("listitem", { name: row.name })).toBeNull();
    }
    const select = screen.getByRole("combobox", { name: "Local model" });
    expect(select).toHaveValue("");
    expect(within(select).getByRole("option", { name: "Auto" })).toBeInTheDocument();
    expect(
      screen.getByText("Auto picks the model for this PC. These settings only change how it runs."),
    ).toBeInTheDocument();
  });

  it("shows what runs now and keeps it loaded or unloads it on a press", async () => {
    const v = PROFILES["16 GB GPU"];
    const running = {
      lines: [
        "Running now: Gemma 4 E4B (Q4_K), loaded on the GPU, 6.9 GB.",
        "Unloads after 4 minutes without replies.",
      ],
      loaded: true,
      keptLoaded: false,
      dynamic: true,
      dynamicHint: "On: each task runs on the model on disk that's best at it.",
    };
    api.getLocalAi.mockResolvedValue({ ...v, running });
    api.setLocalKeepLoaded.mockResolvedValue({ ...v, running: { ...running, keptLoaded: true } });
    api.unloadLocalModel.mockResolvedValue(v);
    render(<LocalAi />);
    const rows = await screen.findByLabelText("Running now");
    expect(rows).toHaveTextContent("Running now: Gemma 4 E4B (Q4_K), loaded on the GPU, 6.9 GB.");
    await userEvent.click(within(rows).getByRole("button", { name: "Keep loaded" }));
    expect(api.setLocalKeepLoaded).toHaveBeenCalledWith(true);
    expect(await within(rows).findByRole("button", { name: "Let it unload" })).toBeInTheDocument();
    await userEvent.click(within(rows).getByRole("button", { name: "Unload now" }));
    expect(api.unloadLocalModel).toHaveBeenCalled();
    expect(await screen.findByText("Unloaded the model. It loads again with the next reply.")).toBeInTheDocument();
    expect(within(rows).queryByRole("button", { name: "Unload now" })).toBeNull();
  });

  it("unloads without promising a reload while Local AI is off", async () => {
    const off = {
      ...PROFILES["16 GB GPU"],
      localUse: { on: false, hint: LOCAL_OFF },
      tidy: { on: false, available: false, hint: TIDY_LOCAL_OFF },
    };
    api.getLocalAi.mockResolvedValue({
      ...off,
      running: {
        lines: ["Running now: Gemma 4 E4B (Q4_K), loaded on the GPU, 6.9 GB."],
        loaded: true,
        keptLoaded: false,
        dynamic: false,
        dynamicHint: "Off: your pick answers every task.",
      },
    });
    api.unloadLocalModel.mockResolvedValue(off);
    render(<LocalAi />);
    const rows = await screen.findByLabelText("Running now");
    await userEvent.click(within(rows).getByRole("button", { name: "Unload now" }));
    expect(api.unloadLocalModel).toHaveBeenCalled();
    expect(await screen.findByText("Unloaded the model.")).toBeInTheDocument();
    expect(screen.queryByText("Unloaded the model. It loads again with the next reply.")).toBeNull();
  });

  it("turns Dynamic off and on from the running rows", async () => {
    const v = PROFILES["16 GB GPU"];
    const running = {
      lines: ["Running now: nothing. The model loads with the next reply."],
      loaded: false,
      keptLoaded: false,
      dynamic: true,
      dynamicHint: "On: each task runs on the model on disk that's best at it.",
    };
    api.getLocalAi.mockResolvedValue({ ...v, running });
    api.setLocalDynamic.mockResolvedValue({
      ...v,
      running: { ...running, dynamic: false, dynamicHint: "Off: your pick answers every task." },
    });
    render(<LocalAi />);
    const rows = await screen.findByLabelText("Running now");
    expect(rows).toHaveTextContent("best at it");
    await userEvent.click(within(rows).getByRole("button", { name: "Turn off Dynamic" }));
    expect(api.setLocalDynamic).toHaveBeenCalledWith(false);
    expect(await within(rows).findByRole("button", { name: "Turn on Dynamic" })).toBeInTheDocument();
    expect(rows).toHaveTextContent("Off: your pick answers every task.");
  });

  it("has no Long reasoning group on Local AI", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["16 GB GPU"]);
    render(<LocalAi />);
    await screen.findByLabelText("Running now");
    expect(screen.queryByRole("group", { name: "Reasoning preference" })).not.toBeInTheDocument();
    expect(screen.queryByText("Long reasoning")).toBeNull();
  });

  it("turns Local AI off at once and pauses the tidy, without saving the page", async () => {
    const v = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    api.setLocalUse.mockResolvedValue({
      ...v,
      localUse: { on: false, hint: LOCAL_OFF },
      tidy: { on: false, available: false, hint: TIDY_LOCAL_OFF },
    });
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Use Local AI" });
    const sw = within(group).getByRole("switch", { name: "Use Local AI on this computer" });
    expect(sw).toHaveAttribute("aria-checked", "true");
    expect(group).toHaveTextContent(LOCAL_ON);
    await userEvent.click(sw);
    expect(api.setLocalUse).toHaveBeenCalledWith(false);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "false"));
    expect(group).toHaveTextContent(LOCAL_OFF);
    expect(await screen.findByText("Local AI is off: nothing runs on the on-device model.")).toBeInTheDocument();
    const tidy = screen.getByRole("group", { name: "Typo tidy" });
    expect(within(tidy).getByRole("switch")).toBeDisabled();
    expect(tidy).toHaveTextContent(TIDY_LOCAL_OFF);
    expect(api.saveLocalAi).not.toHaveBeenCalled();
  });

  it("turns Local AI back on after an older version switched it off", async () => {
    const off = {
      ...PROFILES["16 GB GPU"],
      localUse: { on: false, hint: LOCAL_OFF },
      tidy: { on: false, available: false, hint: TIDY_LOCAL_OFF },
    };
    api.getLocalAi.mockResolvedValue(off);
    api.setLocalUse.mockResolvedValue(PROFILES["16 GB GPU"]);
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Use Local AI" });
    const sw = within(group).getByRole("switch", { name: "Use Local AI on this computer" });
    expect(sw).toHaveAttribute("aria-checked", "false");
    await userEvent.click(sw);
    expect(api.setLocalUse).toHaveBeenCalledWith(true);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "true"));
    expect(await screen.findByText("Local AI is on for this computer.")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Typo tidy" })).getByRole("switch")).toBeEnabled();
  });

  it("says why Local AI didn't change", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["16 GB GPU"]);
    api.setLocalUse.mockRejectedValue("app.json is not valid JSON");
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Use Local AI" });
    await userEvent.click(within(group).getByRole("switch"));
    expect(await screen.findByText("app.json is not valid JSON")).toBeInTheDocument();
    expect(within(group).getByRole("switch")).toHaveAttribute("aria-checked", "true");
  });

  it("turns typo tidy on at once, without saving the page", async () => {
    const v = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    const on =
      "On. While the on-device model is loaded, it fixes typos first (up to 0.3 s); Keep loaded tidies every message. Your chat keeps what you typed; numbers, names, paths and links are never changed.";
    api.setPromptTidy.mockResolvedValue({ ...v, tidy: { on: true, available: true, hint: on } });
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Typo tidy" });
    const sw = within(group).getByRole("switch", { name: "Tidy typos on this computer (can change wording)" });
    expect(sw).toHaveAttribute("aria-checked", "false");
    expect(group).toHaveTextContent("Off. Your messages go to the model exactly as you type them.");
    await userEvent.click(sw);
    expect(api.setPromptTidy).toHaveBeenCalledWith(true);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "true"));
    expect(group).toHaveTextContent(on);
    expect(await screen.findByText("Typo tidy is on: the on-device model fixes typos while it's loaded.")).toBeInTheDocument();
    expect(api.saveLocalAi).not.toHaveBeenCalled();
  });

  it("keeps typo tidy off until a local model is set up", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      tidy: { on: false, available: false, hint: "Off. Set up a local engine and model first." },
    });
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Typo tidy" });
    const sw = within(group).getByRole("switch", { name: "Tidy typos on this computer (can change wording)" });
    expect(sw).toBeDisabled();
    await userEvent.click(sw);
    expect(api.setPromptTidy).not.toHaveBeenCalled();
    expect(group).toHaveTextContent("Off. Set up a local engine and model first.");
  });

  it("lets a paused typo tidy be turned off without a model", async () => {
    const paused = { on: true, available: false, hint: "On, but paused. Set up a local engine and model first." };
    const v = { ...PROFILES["16 GB GPU"], tidy: paused };
    api.getLocalAi.mockResolvedValue(v);
    api.setPromptTidy.mockResolvedValue({
      ...v,
      tidy: { on: false, available: false, hint: "Off. Set up a local engine and model first." },
    });
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Typo tidy" });
    const sw = within(group).getByRole("switch", { name: "Tidy typos on this computer (can change wording)" });
    expect(sw).toHaveAttribute("aria-checked", "true");
    expect(group).toHaveTextContent("On, but paused. Set up a local engine and model first.");
    await userEvent.click(sw);
    expect(api.setPromptTidy).toHaveBeenCalledWith(false);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "false"));
    expect(sw).toBeDisabled();
  });

  it("says why typo tidy didn't change", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["16 GB GPU"]);
    api.setPromptTidy.mockRejectedValue("Set up a local engine and model first.");
    render(<LocalAi />);
    const group = await screen.findByRole("group", { name: "Typo tidy" });
    await userEvent.click(within(group).getByRole("switch"));
    expect(await screen.findByText("Set up a local engine and model first.")).toBeInTheDocument();
    expect(within(group).getByRole("switch")).toHaveAttribute("aria-checked", "false");
  });

  it("shows the Auto status line and what detection couldn't see", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      limits: ["On Wayland GrokHub can't see which app is fullscreen."],
    });
    render(<LocalAi />);
    expect(
      await screen.findByText(
        "T3 · Gemma 4 E4B · Normal (normal use) · about 40 tok/s · 15.9 GB of GPU memory",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Detection is limited on this PC:")).toBeInTheDocument();
    expect(
      screen.getByText("On Wayland GrokHub can't see which app is fullscreen."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Recommended" })).toBeNull();
  });

  it("saves Pause while gaming immediately and preserves legacy idle/battery fields without showing their toggles", async () => {
    const legacy = {
      ...PROFILES["8 GB GPU"],
      config: config({ useIdleTime: false, throttleOnBattery: false }),
    };
    api.getLocalAi.mockResolvedValue(legacy);
    api.saveLocalAi.mockResolvedValue({
      ...legacy,
      config: config({ pauseForGames: false, useIdleTime: false, throttleOnBattery: false }),
    });
    render(<LocalAi />);
    await userEvent.click(await screen.findByLabelText(/Pause while gaming/));
    expect(screen.queryByLabelText(/Use idle time/)).toBeNull();
    expect(screen.queryByLabelText(/Slow down on battery/)).toBeNull();
    expect(api.saveLocalAi).toHaveBeenCalledWith(
      config({ pauseForGames: false, useIdleTime: false, throttleOnBattery: false }),
    );
    expect(
      await screen.findByText("Local AI keeps running while gaming or a fullscreen app is in front."),
    ).toBeInTheDocument();
  });

  it("defaults Switch to a faster model when this one is too slow to off and saves when toggled", async () => {
    const base = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue(base);
    api.saveLocalAi.mockResolvedValue({
      ...base,
      config: config({ autoSwitchTooSlow: true }),
    });
    render(<LocalAi />);
    const toggle = await screen.findByLabelText(/Switch to a faster model when this one is too slow/);
    expect(toggle).not.toBeChecked();
    await userEvent.click(toggle);
    expect(api.saveLocalAi).toHaveBeenCalledWith(config({ autoSwitchTooSlow: true }));
    expect(
      await screen.findByText(
        `${PRODUCT_NAME} switches to a faster model on disk when measured speed falls below 2 tok/s.`,
      ),
    ).toBeInTheDocument();
  });

  it("recovers from an initial load failure with Try again", async () => {
    api.getLocalAi.mockRejectedValueOnce("Hardware probe timed out");
    api.getLocalAi.mockResolvedValueOnce(PROFILES["8 GB GPU"]);
    render(<LocalAi />);
    expect(await screen.findByText("Hardware probe timed out")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText(/Pause while gaming/)).toBeInTheDocument();
    expect(api.getLocalAi).toHaveBeenCalledTimes(2);
  });

  it("a model file with safety training removed asks once before it is added", async () => {
    const v = PROFILES["8 GB GPU"];
    const path = "/models/Llama-3-8B-abliterated.Q4_K_M.gguf";
    const file: LocalFileRow = {
      path,
      name: "Llama-3-8B-abliterated.Q4_K_M.gguf",
      size: "4.6 GB",
      source: "Model file",
      thirdParty: true,
      abliterated: true,
      needsNotice: true,
    };
    api.getLocalAi.mockResolvedValue(v);
    api.checkModelFile.mockResolvedValue(file);
    api.saveLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();

    await userEvent.type(screen.getByLabelText("Model file path"), ` ${path} `);
    await userEvent.click(screen.getByRole("button", { name: "Add a model file" }));
    expect(api.checkModelFile).toHaveBeenCalledWith(path);
    const notice = await screen.findByRole("alertdialog", { name: "About this model" });
    expect(notice).toHaveTextContent(MODEL_NOTICE);
    // Cancel adds nothing; the file waits under On this PC.
    await userEvent.click(within(notice).getByRole("button", { name: "Cancel" }));
    expect(added()).toEqual([]);

    const row = within(screen.getByRole("list", { name: "On this PC" })).getByRole("listitem", {
      name: file.name,
    });
    expect(within(row).getByText("Safety training removed")).toBeInTheDocument();
    await userEvent.click(within(row).getByRole("button", { name: "Add" }));
    await userEvent.click(screen.getByRole("button", { name: "I understand" }));
    expect(added()).toEqual([file.name]);
    expect(screen.queryByRole("list", { name: "On this PC" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(config({ ownFiles: [path], noticeSeen: [path] }));
  });

  it("a file whose notice was read is added without asking, and Remove takes it off", async () => {
    const path = "/models/qwen3-8b.gguf";
    const v = {
      ...PROFILES["8 GB GPU"],
      picker: {
        ...PROFILES["8 GB GPU"].picker,
        onThisPc: [
          {
            path,
            name: "qwen3-8b.gguf",
            size: "4.9 GB",
            source: "Ollama",
            thirdParty: true,
            abliterated: false,
            needsNotice: false,
          },
        ],
      },
    };
    api.getLocalAi.mockResolvedValue(v);
    api.saveLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();
    const row = screen.getByRole("listitem", { name: "qwen3-8b.gguf" });
    expect(row).toHaveTextContent("Ollama · 4.9 GB · /models/qwen3-8b.gguf");
    expect(within(row).getByText("Third-party")).toBeInTheDocument();
    await userEvent.click(within(row).getByRole("button", { name: "Add" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(added()).toEqual(["qwen3-8b.gguf"]);
    const kept = within(screen.getByRole("list", { name: "Added model files" })).getByRole(
      "listitem",
      { name: "qwen3-8b.gguf" },
    );
    await userEvent.click(within(kept).getByRole("button", { name: "Remove" }));
    expect(added()).toEqual([]);
    expect(screen.getByRole("listitem", { name: "qwen3-8b.gguf" })).toHaveTextContent("Add");
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(config());
  });

  it("lists an added Ollama model by its name", async () => {
    const path = `/models/blobs/sha256-${"a".repeat(64)}`;
    const base = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      config: { ...base.config, ownFiles: [path] },
      modelChoices: [{ id: path, name: "llama3:8b" }],
    });
    render(<LocalAi />);
    await openAdvanced();
    expect(added()).toEqual(["llama3:8b"]);
  });

  it("Advanced values save idle unload and app lists by line without repeating Never unload", async () => {
    const v = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    api.saveLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();
    expect(screen.queryByLabelText("Device")).toBeNull();
    expect(screen.queryByText(/Memory caps/)).toBeNull();
    expect(screen.queryByLabelText("Never unload the model")).toBeNull();
    await userEvent.type(screen.getByLabelText("GPU layers"), "20");
    await userEvent.type(screen.getByLabelText("Context"), "16384");
    await userEvent.selectOptions(screen.getByLabelText("KV cache"), "q4");
    const idle = screen.getByLabelText("Unload after idle (minutes)");
    await userEvent.tripleClick(idle);
    await userEvent.keyboard("3");
    await userEvent.type(
      screen.getByLabelText(/Never pause for these apps/),
      "vlc.exe\n\n mpv ",
    );
    await userEvent.type(screen.getByLabelText(/Always pause for these apps/), "blender");
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));

    expect(api.saveLocalAi).toHaveBeenCalledWith(
      config({
        manual: {
          ngl: 20,
          ctx: 16384,
          threads: null,
          kv: "q4",
          idleMinutes: 3,
          neverUnload: false,
          allowApps: ["vlc.exe", "mpv"],
          denyApps: ["blender"],
        },
      }),
    );
  });

  it("offers one switch for splitting a model, only on a computer with two cards that can share it", async () => {
    const v = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    const first = render(<LocalAi />);
    await openAdvanced();
    const name = "Split a model across graphics cards";
    expect(screen.queryByRole("switch", { name })).toBeNull();
    first.unmount();

    api.getLocalAi.mockResolvedValue({ ...v, canSplitGpus: true });
    api.saveLocalAi.mockResolvedValue({ ...v, canSplitGpus: true });
    render(<LocalAi />);
    await openAdvanced();
    const split = await screen.findByRole("switch", { name });
    expect(split).toBeChecked();
    await userEvent.click(split);
    expect(split).not.toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(
      config({ manual: { ...config().manual, splitGpus: false } }),
    );
  });

  it("offers NUMA only on a computer with several memory nodes, and saves the choice", async () => {
    const one = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue({ ...one, numaNodes: 1 });
    const { unmount } = render(<LocalAi />);
    await openAdvanced();
    expect(screen.queryByLabelText(/NUMA/)).toBeNull();
    unmount();

    api.getLocalAi.mockResolvedValue({ ...one, numaNodes: 2 });
    api.saveLocalAi.mockResolvedValue({ ...one, numaNodes: 2 });
    render(<LocalAi />);
    await openAdvanced();
    await userEvent.selectOptions(await screen.findByLabelText("NUMA (2 memory nodes)"), "distribute");
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(
      config({ manual: { ...config().manual, numa: "distribute" } }),
    );
  });

  it("preserves a legacy saved neverUnload value and disables idle unload input", async () => {
    const legacy = {
      ...PROFILES["16 GB GPU"],
      config: config({
        manual: {
          ...config().manual,
          neverUnload: true,
        },
      }),
    };
    api.getLocalAi.mockResolvedValue(legacy);
    api.saveLocalAi.mockResolvedValue(legacy);
    render(<LocalAi />);
    await openAdvanced();
    expect(screen.getByLabelText("Unload after idle (minutes)")).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(legacy.config);
  });

  it("keeps the speed test and Keep loaded off while Local AI is off", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["8 GB GPU"],
      localUse: { on: false, hint: LOCAL_OFF },
      tidy: { on: false, available: false, hint: TIDY_LOCAL_OFF },
    });
    render(<LocalAi />);
    await openAdvanced();
    expect(screen.getByRole("button", { name: "Re-run speed test" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Keep loaded" })).toBeDisabled();
  });

  it("re-runs the speed test and resets Advanced", async () => {
    const v = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    api.runLocalSpeedTest.mockRejectedValue(
      "Set up a local engine and model first, then run the speed test.",
    );
    api.resetLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();
    await userEvent.click(screen.getByRole("button", { name: "Re-run speed test" }));
    const failed = await screen.findByText(
      "Set up a local engine and model first, then run the speed test.",
    );
    expect(failed).toHaveAttribute("role", "status");
    expect(failed).toHaveClass("note", "local-note", "error");
    await userEvent.click(screen.getByRole("button", { name: "Reset Advanced" }));
    expect(api.resetLocalAi).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Reset to defaults" }));
    expect(api.resetLocalAi).toHaveBeenCalledTimes(1);
    const back = await screen.findByText("Advanced settings are back to their defaults.");
    expect(back).toHaveAttribute("role", "status");
    expect(back).not.toHaveClass("error");
    expect(screen.queryByRole("group", { name: RESET_ADVANCED_QUESTION })).toBeNull();
  });

  it("Reset Advanced asks first and Keep my values leaves saved and unsaved values as they were", async () => {
    const v = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    api.saveLocalAi.mockResolvedValue(v);
    render(<LocalAi />);
    await openAdvanced();
    await userEvent.type(screen.getByLabelText("GPU layers"), "20");
    await userEvent.click(screen.getByRole("button", { name: "Reset Advanced" }));
    const ask = screen.getByRole("group", { name: RESET_ADVANCED_QUESTION });
    expect(within(ask).getByRole("button", { name: "Keep my values" })).toHaveFocus();
    await userEvent.click(within(ask).getByRole("button", { name: "Keep my values" }));
    expect(api.resetLocalAi).not.toHaveBeenCalled();
    expect(screen.queryByRole("group", { name: RESET_ADVANCED_QUESTION })).toBeNull();
    expect(screen.getByLabelText("GPU layers")).toHaveValue("20");
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(config({ manual: { ...config().manual, ngl: 20 } }));
  });

  it.each([
    {
      label: /Pause while gaming/,
      saved: { pauseForGames: false },
      line: "Local AI keeps running while gaming or a fullscreen app is in front.",
    },
    {
      label: /Switch to a faster model when this one is too slow/,
      saved: { autoSwitchTooSlow: true },
      line: `${PRODUCT_NAME} switches to a faster model on disk when measured speed falls below 2 tok/s.`,
    },
  ])("flipping $label saves only that field and keeps unsaved GPU layers pending", async ({ label, saved, line }) => {
    const v = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(v);
    api.saveLocalAi.mockImplementation(async (sent) => ({ ...v, config: sent }));
    render(<LocalAi />);
    await openAdvanced();
    await userEvent.type(screen.getByLabelText("GPU layers"), "20");
    await userEvent.type(screen.getByLabelText(/Always pause for these apps/), "blender");
    await userEvent.click(screen.getByLabelText(label));

    expect(api.saveLocalAi).toHaveBeenCalledTimes(1);
    expect(api.saveLocalAi).toHaveBeenLastCalledWith(config(saved));
    expect(api.saveLocalAi.mock.calls[0][0].manual.ngl).toBeNull();
    expect(await screen.findByText(line)).toBeInTheDocument();
    expect(screen.getByLabelText("GPU layers")).toHaveValue("20");
    expect(screen.getByLabelText(/Always pause for these apps/)).toHaveValue("blender");

    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenLastCalledWith(
      config({ ...saved, manual: { ...config().manual, ngl: 20, denyApps: ["blender"] } }),
    );
  });

  it("compares Vulkan and ROCm once per click and shows the engine now in use", async () => {
    const before = {
      ...PROFILES["8 GB GPU"],
      engineCompare: "Using Vulkan. ROCm hasn't been compared yet.",
    };
    const line = "Using ROCm: 80 tokens/s, Vulkan 40 tokens/s.";
    api.getLocalAi.mockResolvedValue(before);
    let finish: (line: string) => void = () => undefined;
    api.compareLocalEngines.mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    render(<LocalAi />);
    expect(await screen.findByText(before.engineCompare)).toBeInTheDocument();
    await userEvent.dblClick(screen.getByRole("button", { name: "Compare Vulkan and ROCm" }));
    expect(api.compareLocalEngines).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Comparing…" })).toBeDisabled();

    api.getLocalAi.mockResolvedValue({ ...before, engineCompare: line });
    finish(line);
    expect(await screen.findByRole("status")).toHaveTextContent(line);
    expect(screen.queryByText(before.engineCompare)).toBeNull();
    expect(screen.getByRole("button", { name: "Compare Vulkan and ROCm" })).toBeEnabled();
  });

  it("shows why a comparison stopped, and no button without a second engine", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["8 GB GPU"],
      engineCompare: "Using Vulkan. ROCm hasn't been compared yet.",
    });
    api.compareLocalEngines.mockRejectedValue(
      new Error("A game is using the GPU. Compare the engines after it."),
    );
    const { unmount } = render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Compare Vulkan and ROCm" }));
    expect(
      await screen.findByText("A game is using the GPU. Compare the engines after it."),
    ).toBeInTheDocument();
    unmount();

    api.getLocalAi.mockResolvedValue(PROFILES["8 GB GPU"]);
    render(<LocalAi />);
    expect(await screen.findByLabelText("Local engine")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Compare Vulkan and ROCm" })).toBeNull();
  });

  it("offers Get engine when the local engine is missing", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["8 GB GPU"]);
    api.startLocalEngineDownload.mockResolvedValue({
      ...missingEngine(),
      state: "downloading",
      button: "Cancel",
      progress: {
        done: 0,
        total: 32_000_000,
        verifying: false,
        line: "Downloading engine b11602: 0 of 32 MB",
      },
    });
    render(<LocalAi />);
    expect(await screen.findByLabelText("Local engine")).toBeInTheDocument();
    expect(screen.getByText(/llama\.cpp b11602/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Get engine b11602 (32 MB)" }));
    expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveClass("get-engine");
    expect(screen.getByText("Downloading engine b11602: 0 of 32 MB (0%)")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Local engine download progress" })).toHaveAttribute(
      "aria-valuenow",
      "0",
    );
    expect(screen.queryByRole("button", { name: "Get engine b11602 (32 MB)" })).toBeNull();

    // The ready event clears Cancel on its own, before the panel re-reads.
    api.getLocalAi.mockResolvedValue({ ...PROFILES["8 GB GPU"], engine: READY });
    engineEvent({
      state: "ready",
      progress: null,
      error: null,
      message: "Installed llama.cpp b11602 (32 MB) at /home/user/.config/Loadout/bin/llama-server",
    });
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(screen.queryByText(/Downloading engine/)).toBeNull();
    const note = screen.getByText(/Installed llama\.cpp b11602/);
    expect(note).toHaveAttribute("role", "status");
    expect(note).not.toHaveClass("error");
    expect(await screen.findByText(/llama-server is ready at/)).toBeInTheDocument();
    expect(api.getLocalAi).toHaveBeenCalledTimes(2);
  });

  it.each([
    {
      name: "an outdated engine",
      hint: "Engine outdated: b12977 is installed; update to b13695",
      outdated: true,
    },
    {
      name: "an engine whose ROCm libraries are missing",
      hint: "llama-server is ready · its GPU backend can't load without hipblas.dll",
      outdated: false,
    },
  ])("starts replacing $name once when Local AI opens", async ({ hint, outdated }) => {
    const engine = {
      ...READY,
      hint,
      button: "Update engine b13695 (28 MB)",
      needsUpdate: true,
      outdated,
    };
    api.getLocalAi.mockResolvedValue({ ...PROFILES["8 GB GPU"], engine });
    api.startLocalEngineDownload.mockResolvedValue({
      ...engine,
      button: "",
      progress: {
        done: 0,
        total: 32_000_000,
        verifying: false,
        line: "Downloading engine b13695: 0 of 32 MB",
      },
    });
    render(<LocalAi />);
    await waitFor(() => expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1));
    const panel = await screen.findByLabelText("Local engine");
    expect(within(panel).getByText(hint)).toBeInTheDocument();
    expect(await screen.findByText(/Downloading engine b13695/)).toBeInTheDocument();

    engineEvent({
      state: "ready",
      progress: null,
      error: "download failed",
      message: "download failed",
    });
    const update = await screen.findByRole("button", { name: "Update engine b13695 (28 MB)" });
    expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1);
    await userEvent.click(update);
    expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(2);
  });

  it("leaves a current engine alone when Local AI opens", async () => {
    api.getLocalAi.mockResolvedValue({ ...PROFILES["8 GB GPU"], engine: READY });
    render(<LocalAi />);
    expect(await screen.findByText(/llama-server is ready at/)).toBeInTheDocument();
    expect(api.startLocalEngineDownload).not.toHaveBeenCalled();
  });

  it("a failed engine download shows its error in the error colour and offers Get engine again", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["8 GB GPU"]);
    api.startLocalEngineDownload.mockResolvedValue({
      ...missingEngine(),
      state: "downloading",
      button: "Cancel",
      progress: { done: 0, total: 32_000_000, verifying: false, line: "Downloading engine b11602: 0 of 32 MB" },
    });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Get engine b11602 (32 MB)" }));
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    const failed =
      "The engine download didn't match its published checksum, so it was deleted. Try Get engine again.";
    engineEvent({ state: "missing", progress: null, error: failed, message: failed });
    const line = screen.getByText(failed, { selector: ".local-engine-error" });
    expect(line).toHaveClass("note", "error");
    expect(line).toHaveAttribute("role", "status");
    expect(screen.getByText(failed, { selector: ".local-note" })).toHaveClass("error");
    expect(screen.getByRole("button", { name: "Get engine b11602 (32 MB)" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("a catalog build with its safety training removed asks once, in its own words", async () => {
    const path = "/home/user/Loadout/models/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
    const file: LocalFileRow = {
      path,
      name: "Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf",
      size: "5 GB",
      source: "Nyx Agent models",
      thirdParty: false,
      abliterated: true,
      needsNotice: true,
    };
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["8 GB GPU"],
      picker: { ...PROFILES["8 GB GPU"].picker, onThisPc: [file] },
    });
    render(<LocalAi />);
    await openAdvanced();
    const row = screen.getByRole("listitem", { name: file.name });
    expect(within(row).getByText("Safety training removed")).toBeInTheDocument();
    expect(within(row).queryByText("Third-party")).toBeNull();
    await userEvent.click(within(row).getByRole("button", { name: "Add" }));
    const notice = await screen.findByRole("alertdialog", { name: "About this model" });
    expect(notice).toHaveTextContent(ABLITERATED_NOTICE);
    expect(notice).not.toHaveTextContent(MODEL_NOTICE);
    await userEvent.click(screen.getByRole("button", { name: "I understand" }));
    expect(added()).toEqual([file.name]);
  });

  it("a running draft download keeps its progress and Cancel in view", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      draftOffers: [GEMMA_OFFER],
      draftProgress: GEMMA_PROGRESS,
    });
    api.cancelLocalDrafterDownload.mockResolvedValue(undefined);
    render(<LocalAi />);
    const offer = await screen.findByLabelText("Draft model offer");
    expect(offer.closest("details")).toBeNull();
    expect(within(offer).getByText("Downloading Gemma 4 E2B: 1.2 of 3.2 GB (38%)")).toBeInTheDocument();
    expect(within(offer).getByRole("progressbar", { name: "Draft model download progress" })).toHaveAttribute(
      "aria-valuenow",
      "38",
    );
    await userEvent.click(within(offer).getByRole("button", { name: "Cancel draft download" }));
    expect(api.cancelLocalDrafterDownload).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Cancelled the draft model download.")).toHaveAttribute(
      "role",
      "status",
    );
  });

  it("shows draft size before start and 4.2 GB at 50% with Cancel cleanup", async () => {
    const offer = {
      ...GEMMA_OFFER,
      sizeLabel: "4.2 GB",
      button: "Install and run draft model (4.2 GB)",
    };
    const half = {
      id: offer.id,
      done: 2_250_799_767,
      total: 4_501_599_534,
      verifying: false,
      line: "Downloading Gemma 4 E2B: 2.1 of 4.2 GB",
    };
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      draftOffers: [offer],
      draftOffer: offer,
      draftProgress: null,
    });
    render(<LocalAi />);
    await openAdvanced();
    expect(
      await screen.findByRole("button", { name: "Install and run draft model (4.2 GB)" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();

    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      draftOffers: [offer],
      draftOffer: offer,
      draftProgress: half,
    });
    api.startLocalDrafterDownload.mockResolvedValue(offer);
    await userEvent.click(screen.getByRole("button", { name: "Install and run draft model (4.2 GB)" }));
    drafterEvent({
      state: "downloading",
      progress: half,
      error: null,
      message: null,
    });
    expect(await screen.findByText("Downloading Gemma 4 E2B: 2.1 of 4.2 GB (50%)")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Draft model download progress" })).toHaveAttribute(
      "aria-valuenow",
      "50",
    );
    api.cancelLocalDrafterDownload.mockResolvedValue(undefined);
    await userEvent.click(screen.getByRole("button", { name: "Cancel draft download" }));
    expect(api.cancelLocalDrafterDownload).toHaveBeenCalledTimes(1);
  });

  it("a paused draft download offers Resume until the panel re-reads", async () => {
    const v = { ...PROFILES["16 GB GPU"], draftOffers: [GEMMA_OFFER], draftProgress: GEMMA_PROGRESS };
    api.getLocalAi.mockResolvedValueOnce(v).mockReturnValue(new Promise<LocalAiView>(() => {}));
    render(<LocalAi />);
    expect(await screen.findByRole("button", { name: "Cancel draft download" })).toBeInTheDocument();
    drafterEvent({
      state: "paused",
      progress: null,
      error: null,
      message: "Paused Gemma 4 E2B at 1.2 of 3.2 GB. Resume picks up where it stopped.",
    });
    expect(screen.getByRole("button", { name: "Resume…" })).toHaveClass("install-draft");
    api.startLocalDrafterDownload.mockResolvedValue(GEMMA_OFFER);
    await userEvent.click(screen.getByRole("button", { name: "Resume…" }));
    expect(api.startLocalDrafterDownload).toHaveBeenCalledWith("gemma-4-e4b-it-abliterated-q4_k");
    expect(screen.queryByText(/Downloading Gemma 4 E2B/)).toBeNull();
    expect(api.getLocalAi).toHaveBeenCalledTimes(2);
  });

  it("offers the draft install for Auto's pick under Advanced when its drafter is missing", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["16 GB GPU"],
      draftOffers: [GEMMA_OFFER],
      draftOffer: GEMMA_OFFER,
    });
    api.startLocalDrafterDownload.mockResolvedValue(GEMMA_OFFER);
    render(<LocalAi />);
    await openAdvanced();
    const offer = await screen.findByLabelText("Draft model offer");
    expect(offer.closest("details")).toHaveClass("local-advanced");
    expect(offer).toHaveTextContent(
      "Optional: Gemma 4 E2B can draft replies for Gemma 4 E4B, which can make them faster on some machines.",
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Install and run draft model (3.2 GB)" }),
    );
    expect(api.startLocalDrafterDownload).toHaveBeenCalledWith("gemma-4-e4b-it-abliterated-q4_k");
  });

  it("shows a blocked GGUF error without an Add button", async () => {
    const blocked: LocalFileRow = {
      path: "/models/quarantine/evil.gguf",
      name: "evil.gguf",
      size: "4.6 GB",
      source: "Nyx Agent models",
      thirdParty: true,
      abliterated: false,
      needsNotice: true,
      blocked: "Blocked: 16 bytes sit after the last tensor.",
    };
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["8 GB GPU"],
      picker: {
        ...PROFILES["8 GB GPU"].picker,
        onThisPc: [blocked],
      },
    });
    render(<LocalAi />);
    await openAdvanced();
    const row = await screen.findByRole("listitem", { name: "evil.gguf" });
    expect(row).toHaveTextContent("Not safe, skipped");
    expect(row).toHaveTextContent("16 bytes sit after the last tensor.");
    expect(row.textContent).not.toMatch(/\bBlocked:/i);
    expect(within(row).queryByRole("button", { name: "Add" })).toBeNull();
  });

  it("picks an installed model and force-loads it", async () => {
    const base = PROFILES["8 GB GPU"];
    const id = IDS["Gemma 4 E4B"];
    api.getLocalAi.mockResolvedValue(base);
    api.setLocalPreferred.mockResolvedValue({
      ...base,
      config: config({ preferredModel: id }),
      forcedLabel: "Gemma 4 E4B",
      loadingModel: true,
      running: { ...base.running, keptLoaded: true },
    });
    render(<LocalAi />);
    const select = await screen.findByRole("combobox", { name: "Local model" });
    await userEvent.selectOptions(select, id);
    expect(api.setLocalPreferred).toHaveBeenCalledWith(id);
    expect(
      await screen.findByText("Loading the selected local model…", {
        selector: ".local-preferred-loading",
      }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Local: Gemma 4 E4B")).toHaveTextContent("Local: Gemma 4 E4B");
  });

  it("keeps the choice on a failed load and offers Back to Auto", async () => {
    const base = PROFILES["8 GB GPU"];
    const id = IDS["Gemma 4 E4B"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      config: config({ preferredModel: id }),
      forcedLabel: "Gemma 4 E4B",
      loadError: "Not enough memory to load this model.",
      modelChoices: [{ id, name: "Gemma 4 E4B" }],
    });
    api.setLocalPreferred.mockResolvedValue({
      ...base,
      config: config({ preferredModel: "" }),
      forcedLabel: null,
      loadError: null,
    });
    render(<LocalAi />);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Not enough memory to load this model.",
    );
    await userEvent.click(screen.getByRole("button", { name: "Back to Auto" }));
    expect(api.setLocalPreferred).toHaveBeenCalledWith("");
    await waitFor(() => expect(screen.getByRole("combobox", { name: "Local model" })).toHaveValue(""));
  });

  it("offers one-click fixes after a model runs out of memory and reports what's left", async () => {
    const base = PROFILES["8 GB GPU"];
    const shorter = { fix: "lowerContext" as const, label: "Shorten its memory of the chat to 4096 tokens" };
    const smaller = { fix: "smallerModel" as const, label: "Use Gemma 4 E2B instead" };
    const line = "Gemma 4 E4B ran out of memory. Pick a fix and it loads again.";
    api.getLocalAi.mockResolvedValue({ ...base, memoryFix: { line, fixes: [shorter, smaller] } });
    applyMemoryFix.mockResolvedValueOnce({ ...base, memoryFix: { line, fixes: [smaller] } });
    applyMemoryFix.mockResolvedValueOnce(base);
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: shorter.label }));
    expect(applyMemoryFix).toHaveBeenLastCalledWith("lowerContext");
    await waitFor(() => expect(screen.queryByRole("button", { name: shorter.label })).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: smaller.label }));
    expect(applyMemoryFix).toHaveBeenLastCalledWith("smallerModel");
    expect(await screen.findByText("Fixed: the model is loaded.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Out of memory fixes" })).toBeNull();
  });

  it("renders immediately without loading spinner when reopened with cached hardware view and rescans on Rescan link click", async () => {
    const first = PROFILES["8 GB GPU"];
    const updated = {
      ...PROFILES["16 GB GPU"],
      status: {
        ...PROFILES["16 GB GPU"].status,
        reason: "rescanned fresh hardware",
      },
    };
    api.getLocalAi.mockResolvedValueOnce(first);
    const { unmount } = render(<LocalAi />);
    await screen.findByRole("combobox", { name: "Local model" });
    unmount();

    // Second open starts with cached view immediately (no "Reading this PC's hardware…" flash).
    let resolveBackground: (v: LocalAiView) => void = () => {};
    api.getLocalAi.mockImplementationOnce(() => new Promise<LocalAiView>((r) => (resolveBackground = r)));
    api.rescanLocalAi.mockResolvedValueOnce(updated);

    render(<LocalAi />);
    expect(screen.queryByText("Reading this PC's hardware…")).toBeNull();
    expect(document.querySelector(".local-status")).toHaveTextContent("Gemma 4 E4B");

    resolveBackground(first);
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalledTimes(2));

    await userEvent.click(screen.getByRole("button", { name: "Rescan" }));
    expect(api.rescanLocalAi).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(document.querySelector(".local-status")).toHaveTextContent("rescanned fresh hardware"),
    );
  });

  it("does not render a duplicate Local AI heading inside Settings", async () => {
    let resolveLoad: (v: LocalAiView) => void = () => {};
    api.getLocalAi.mockImplementationOnce(() => new Promise<LocalAiView>((r) => (resolveLoad = r)));

    render(<LocalAi />);
    expect(screen.getByRole("region", { name: "Local AI" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Local AI" })).toBeNull();

    resolveLoad(PROFILES["16 GB GPU"]);
    await screen.findByRole("combobox", { name: "Local model" });
    expect(screen.queryByRole("heading", { name: "Local AI" })).toBeNull();
  });

  it("shows a link to open the Skill & pack store when provided", async () => {
    const onOpenStore = vi.fn();
    api.getLocalAi.mockResolvedValue(PROFILES["16 GB GPU"]);
    render(<LocalAi onOpenStore={onOpenStore} />);
    const btn = await screen.findByRole("button", { name: "Open skill & pack store" });
    await userEvent.click(btn);
    expect(onOpenStore).toHaveBeenCalledTimes(1);
  });

  it("shows the quiet Using Host GPU badge when borrowing a paired host GPU", async () => {
    api.getLocalAi.mockResolvedValue({
      ...PROFILES["T1 laptop"],
      hostGpu: {
        hubId: "d-desk",
        hubName: "Desk GPU",
        tier: "T3",
        model: "gemma-4-26b",
      },
    });
    const { unmount } = render(<LocalAi />);
    expect(await screen.findByText("Using Host GPU")).toBeInTheDocument();

    unmount();
    resetLocalAiViewCache();
    api.getLocalAi.mockResolvedValue(PROFILES["T1 laptop"]);
    render(<LocalAi />);
    await screen.findByRole("button", { name: "Rescan" });
    expect(screen.queryByText("Using Host GPU")).toBeNull();
  });

  it("shows immediate unload and load progress before setLocalPreferred resolves", async () => {
    const base = PROFILES["16 GB GPU"];
    const nextId = IDS["Gemma 4 E4B"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      status: { ...base.status, model: "Gemma 4 26B-A4B" },
      running: {
        ...base.running,
        loaded: true,
        lines: ["Running now: Gemma 4 26B-A4B (Q4_K_M) on GPU"],
      },
    });
    let resolveSwitch: (v: LocalAiView) => void = () => {};
    api.setLocalPreferred.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveSwitch = resolve)),
    );

    render(<LocalAi />);
    const select = await screen.findByRole("combobox", { name: "Local model" });
    await userEvent.selectOptions(select, nextId);

    // Before the backend IPC returns, immediate unload progress appears and dropdown shows pick.
    expect(
      screen.getByText("Unloading Gemma 4 26B-A4B…", { selector: ".local-preferred-loading" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Unloading Gemma 4 26B-A4B…" })).toBeInTheDocument();
    expect(select).toHaveValue(nextId);

    // Streaming backend event advances step from unloading -> loading -> idle.
    modelLoadEvent({
      phase: "loading",
      model: "Gemma 4 E4B",
      label: "Loading Gemma 4 E4B",
    });
    expect(
      screen.getByText("Loading Gemma 4 E4B…", { selector: ".local-preferred-loading" }),
    ).toBeInTheDocument();

    modelLoadEvent({ phase: "idle", model: "", label: "" });
    resolveSwitch({
      ...base,
      config: config({ preferredModel: nextId }),
      status: { ...base.status, model: "Gemma 4 E4B" },
      forcedLabel: "Gemma 4 E4B",
      loadingModel: false,
      running: {
        ...base.running,
        loaded: true,
        keptLoaded: true,
        lines: ["Running now: Gemma 4 E4B (Q4_K_M) on GPU"],
      },
    });

    await waitFor(() =>
      expect(screen.queryByRole("progressbar")).toBeNull(),
    );
    expect(
      screen.getByText("Local: Gemma 4 E4B is loaded and replaces online models."),
    ).toBeInTheDocument();
  });

  it("never claims a model is loaded when running.loaded is false", async () => {
    const base = PROFILES["8 GB GPU"];
    const nextId = IDS["Gemma 4 E4B"];
    api.getLocalAi.mockResolvedValue(base);
    api.setLocalPreferred.mockResolvedValue({
      ...base,
      config: config({ preferredModel: nextId }),
      forcedLabel: "Gemma 4 E4B",
      loadingModel: false,
      loadError: null,
      running: { ...base.running, loaded: false, lines: [] },
    });

    render(<LocalAi />);
    const select = await screen.findByRole("combobox", { name: "Local model" });
    await userEvent.selectOptions(select, nextId);

    expect(
      await screen.findByText("Could not load Gemma 4 E4B."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/is loaded and replaces online models/)).toBeNull();
  });

  it("shows deferred note instead of is loaded while another reply is still running", async () => {
    const base = PROFILES["16 GB GPU"];
    const nextId = IDS["Gemma 4 E4B"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      status: { ...base.status, model: "Gemma 4 26B-A4B" },
      running: {
        ...base.running,
        loaded: true,
        lines: ["Running now: Gemma 4 26B-A4B (Q4_K_M) on GPU"],
      },
    });
    api.setLocalPreferred.mockResolvedValue({
      ...base,
      config: config({ preferredModel: nextId }),
      status: { ...base.status, model: "Gemma 4 26B-A4B" },
      forcedLabel: "Gemma 4 E4B",
      loadingModel: false,
      loadError: null,
      running: {
        ...base.running,
        loaded: true,
        keptLoaded: true,
        lines: ["Running now: Gemma 4 26B-A4B (Q4_K_M) on GPU"],
      },
    });

    render(<LocalAi />);
    const select = await screen.findByRole("combobox", { name: "Local model" });
    await userEvent.selectOptions(select, nextId);

    expect(
      await screen.findByText("Saved Gemma 4 E4B; it will switch on your next local reply."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Local: Gemma 4 E4B")).toHaveTextContent(
      "Local: Gemma 4 E4B (pending)",
    );
    expect(screen.queryByText(/is loaded and replaces online models/)).toBeNull();
  });

  it("registers the model-load listener once, so an event reaches it once, and removes it on unmount", async () => {
    api.getLocalAi.mockResolvedValue(PROFILES["16 GB GPU"]);

    const { unmount } = render(<LocalAi />);
    await screen.findByRole("combobox", { name: "Local model" });
    await waitFor(() => expect(api.onLocalModelLoad).toHaveBeenCalledTimes(1));
    expect(modelLoadEvents).toHaveLength(1);

    modelLoadEvent({ phase: "loading", model: "Gemma 4 E4B", label: "Loading Gemma 4 E4B" });
    expect(modelLoadDeliveries.count).toBe(1);
    expect(
      screen.getByText("Loading Gemma 4 E4B…", { selector: ".local-preferred-loading" }),
    ).toBeInTheDocument();

    unmount();
    expect(modelLoadEvents).toHaveLength(0);

    modelLoadEvent({ phase: "idle", model: "", label: "" });
    expect(modelLoadDeliveries.count).toBe(1);
  });

  it("guards Local AI action buttons against double-clicks and renders feedback beside each control", async () => {
    const base = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      engine: { ...base.engine, state: "missing", button: "Get engine" },
      draftOffer: GEMMA_OFFER,
      running: { ...base.running, loaded: true, keptLoaded: false, dynamic: false },
    });

    let resolveKeep: (v: LocalAiView) => void = () => {};
    api.setLocalKeepLoaded.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveKeep = resolve)),
    );
    let resolveDyn: (v: LocalAiView) => void = () => {};
    api.setLocalDynamic.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveDyn = resolve)),
    );
    let resolveUnload: (v: LocalAiView) => void = () => {};
    api.unloadLocalModel.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveUnload = resolve)),
    );
    let resolveUse: (v: LocalAiView) => void = () => {};
    api.setLocalUse.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveUse = resolve)),
    );
    let resolveTidy: (v: LocalAiView) => void = () => {};
    api.setPromptTidy.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (resolveTidy = resolve)),
    );
    let resolveEngine: (v: LocalAiView["engine"]) => void = () => {};
    api.startLocalEngineDownload.mockImplementationOnce(
      () => new Promise<LocalAiView["engine"]>((resolve) => (resolveEngine = resolve)),
    );
    let rejectDraft: (e: Error) => void = () => {};
    api.startLocalDrafterDownload.mockImplementationOnce(
      () => new Promise<void>((_, reject) => (rejectDraft = reject)),
    );
    let resolveCancelEngine: () => void = () => {};
    api.cancelLocalEngineDownload.mockImplementationOnce(
      () => new Promise<void>((resolve) => (resolveCancelEngine = resolve)),
    );

    render(<LocalAi />);
    await screen.findByRole("button", { name: "Keep loaded" });

    // Double-click Keep loaded -> 1 call, disabled while pending, confirmation inside Running now.
    await userEvent.dblClick(screen.getByRole("button", { name: "Keep loaded" }));
    expect(api.setLocalKeepLoaded).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Keep loaded" })).toBeDisabled();
    resolveKeep({ ...base, running: { ...base.running, loaded: true, keptLoaded: true, dynamic: false } });
    const runningGroup = screen.getByLabelText("Running now");
    expect(
      await within(runningGroup).findByText("Model will stay loaded."),
    ).toBeInTheDocument();

    // Toggle back to Let it unload -> confirmation inside Running now.
    api.setLocalKeepLoaded.mockResolvedValueOnce({
      ...base,
      running: { ...base.running, loaded: true, keptLoaded: false, dynamic: false },
    });
    await userEvent.click(screen.getByRole("button", { name: "Let it unload" }));
    expect(
      await within(runningGroup).findByText("Model can unload when idle."),
    ).toBeInTheDocument();

    // Double-click Dynamic & Unload now -> 1 call each, disabled while pending.
    await userEvent.dblClick(screen.getByRole("button", { name: "Turn on Dynamic" }));
    expect(api.setLocalDynamic).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Turn on Dynamic" })).toBeDisabled();
    resolveDyn({ ...base, running: { ...base.running, loaded: true, dynamic: true } });
    expect(
      await within(runningGroup).findByText("Dynamic is on: each task gets the model best at it."),
    ).toBeInTheDocument();

    await userEvent.dblClick(screen.getByRole("button", { name: "Unload now" }));
    expect(api.unloadLocalModel).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Unload now" })).toBeDisabled();
    resolveUnload({ ...base, running: { ...base.running, loaded: false } });
    expect(
      await within(runningGroup).findByText("Unloaded the model. It loads again with the next reply."),
    ).toBeInTheDocument();

    // Running error renders inline inside Running now with .error class.
    api.setLocalDynamic.mockRejectedValueOnce(new Error("dynamic toggle failed"));
    await userEvent.click(screen.getByRole("button", { name: "Turn off Dynamic" }));
    expect(await within(runningGroup).findByText("dynamic toggle failed")).toHaveClass(
      "note",
      "local-note",
      "error",
    );

    // Double-click Typo tidy -> 1 call, disabled while pending, status & error inside Typo tidy group.
    const tidyGroup = screen.getByRole("group", { name: "Typo tidy" });
    await userEvent.dblClick(within(tidyGroup).getByRole("switch"));
    expect(api.setPromptTidy).toHaveBeenCalledTimes(1);
    expect(within(tidyGroup).getByRole("switch")).toBeDisabled();
    resolveTidy({ ...base, tidy: { ...base.tidy, on: true } });
    expect(
      await within(tidyGroup).findByText("Typo tidy is on: the on-device model fixes typos while it's loaded."),
    ).toBeInTheDocument();
    api.setPromptTidy.mockRejectedValueOnce(new Error("tidy save failed"));
    await userEvent.click(within(tidyGroup).getByRole("switch"));
    expect(await within(tidyGroup).findByText("tidy save failed")).toHaveClass(
      "note",
      "local-note",
      "error",
    );

    // Double-click Use Local AI -> 1 call, disabled while pending, status & error inside Use Local AI group.
    const useGroup = screen.getByRole("group", { name: "Use Local AI" });
    await userEvent.dblClick(within(useGroup).getByRole("switch"));
    expect(api.setLocalUse).toHaveBeenCalledTimes(1);
    expect(within(useGroup).getByRole("switch")).toBeDisabled();
    resolveUse({ ...base, localUse: { ...base.localUse, on: false } });
    expect(
      await within(useGroup).findByText("Local AI is off: nothing runs on the on-device model."),
    ).toBeInTheDocument();
    api.setLocalUse.mockRejectedValueOnce(new Error("use toggle failed"));
    await userEvent.click(within(useGroup).getByRole("switch"));
    expect(await within(useGroup).findByText("use toggle failed")).toHaveClass(
      "note",
      "local-note",
      "error",
    );

    // Double-click Get engine & Cancel -> 1 call each, disabled while pending, status & error inside Local engine.
    await userEvent.dblClick(screen.getByRole("button", { name: "Get engine" }));
    expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Get engine" })).toBeDisabled();
    resolveEngine({ ...base.engine, state: "downloading", button: "Cancel" });
    const engineGroup = screen.getByLabelText("Local engine");
    await userEvent.dblClick(await within(engineGroup).findByRole("button", { name: "Cancel" }));
    expect(api.cancelLocalEngineDownload).toHaveBeenCalledTimes(1);
    expect(within(engineGroup).getByRole("button", { name: "Cancel" })).toBeDisabled();
    resolveCancelEngine();
    expect(
      await within(engineGroup).findByText("Cancelled the engine download."),
    ).toBeInTheDocument();
    api.cancelLocalEngineDownload.mockRejectedValueOnce(new Error("engine cancel failed"));
    await userEvent.click(within(engineGroup).getByRole("button", { name: "Cancel" }));
    expect(await within(engineGroup).findByText("engine cancel failed")).toHaveClass(
      "note",
      "local-note",
      "error",
    );

    // Double-click Install draft -> disabled while pending, failure renders inline with .error class.
    await userEvent.click(screen.getByText("Advanced"));
    const draftGroup = screen.getByLabelText("Draft model offer");
    const draftBtn = within(draftGroup).getByRole("button", { name: GEMMA_OFFER.button });
    await userEvent.dblClick(draftBtn);
    expect(api.startLocalDrafterDownload).toHaveBeenCalledTimes(1);
    expect(draftBtn).toBeDisabled();
    rejectDraft(new Error("draft server down"));
    const draftErr = await within(draftGroup).findByText("draft server down");
    expect(draftErr).toHaveClass("note", "local-note", "error");
  });

  it("falls back to the panel status slot for draft errors when the draft offer block is gone", async () => {
    const base = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      draftOffer: GEMMA_OFFER,
    });
    let rejectDraft: (e: Error) => void = () => {};
    api.startLocalDrafterDownload.mockImplementationOnce(
      () => new Promise<void>((_, reject) => (rejectDraft = reject)),
    );

    render(<LocalAi />);
    await userEvent.click(await screen.findByText("Advanced"));
    const draftGroup = screen.getByLabelText("Draft model offer");
    await userEvent.click(within(draftGroup).getByRole("button", { name: GEMMA_OFFER.button }));

    // Rescan returns a view with no draft offer / progress / pause before the click rejects.
    api.rescanLocalAi.mockResolvedValueOnce({ ...base, draftOffer: null });
    await userEvent.click(screen.getByRole("button", { name: "Rescan" }));
    await waitFor(() => expect(screen.queryByLabelText("Draft model offer")).toBeNull());

    rejectDraft(new Error("draft offer expired"));
    const fallbackErr = await screen.findByText("draft offer expired");
    expect(fallbackErr).toHaveClass("note", "local-note", "error");
  });

  it("allows GPU layers to hold 0 and lets Unload after idle be cleared without snapping to 1", async () => {
    const base = PROFILES["16 GB GPU"];
    api.getLocalAi.mockResolvedValue(base);
    api.saveLocalAi.mockImplementation(async (sent) => ({ ...base, config: sent }));
    render(<LocalAi />);
    await openAdvanced();

    const nglInput = screen.getByLabelText("GPU layers");
    await userEvent.type(nglInput, "0");
    expect(nglInput).toHaveValue("0");

    // Flipping a top-level toggle must keep unsaved "0" in GPU layers.
    await userEvent.click(screen.getByLabelText(/Pause while gaming/));
    expect(api.saveLocalAi).toHaveBeenCalledTimes(1);
    expect(api.saveLocalAi.mock.calls[0][0].manual.ngl).toBeNull();
    expect(nglInput).toHaveValue("0");

    // Clearing Unload after idle keeps it empty mid-edit so typing "25" produces "25", not "125".
    const idleInput = screen.getByLabelText("Unload after idle (minutes)");
    await userEvent.clear(idleInput);
    expect(idleInput).toHaveValue("");
    await userEvent.type(idleInput, "25");
    expect(idleInput).toHaveValue("25");

    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenLastCalledWith(
      config({
        pauseForGames: false,
        manual: {
          ...config().manual,
          ngl: 0,
          idleMinutes: 25,
        },
      }),
    );
    expect(nglInput).toHaveValue("0");

    // Clearing GPU layers back to blank saves null (Auto).
    await userEvent.clear(nglInput);
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenLastCalledWith(
      config({
        pauseForGames: false,
        manual: {
          ...config().manual,
          ngl: null,
          idleMinutes: 25,
        },
      }),
    );
  });

  it("moves focus to I understand on open, closes on Escape, and returns focus to Add", async () => {
    const base = PROFILES["8 GB GPU"];
    const path = "/models/third-party-chat.gguf";
    const file: LocalFileRow = {
      path,
      name: "third-party-chat.gguf",
      size: "4.6 GB",
      source: "On this PC",
      thirdParty: true,
      abliterated: false,
      needsNotice: true,
    };
    api.getLocalAi.mockResolvedValue({
      ...base,
      picker: { ...base.picker, onThisPc: [file] },
    });

    render(<LocalAi />);
    await openAdvanced();

    const row = within(screen.getByRole("list", { name: "On this PC" })).getByRole("listitem", {
      name: file.name,
    });
    const addBtn = within(row).getByRole("button", { name: "Add" });
    await userEvent.click(addBtn);

    const notice = await screen.findByRole("alertdialog", { name: "About this model" });
    const acceptBtn = within(notice).getByRole("button", { name: "I understand" });
    expect(document.activeElement).toBe(acceptBtn);

    // Escape closes/cancels the notice without adding the file and restores focus to Add.
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("alertdialog", { name: "About this model" })).toBeNull();
    expect(added()).toEqual([]);
    expect(document.activeElement).toBe(addBtn);

    // Re-opening and clicking Cancel also closes and returns focus to Add.
    await userEvent.click(addBtn);
    const reopened = await screen.findByRole("alertdialog", { name: "About this model" });
    expect(document.activeElement).toBe(within(reopened).getByRole("button", { name: "I understand" }));
    await userEvent.click(within(reopened).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog", { name: "About this model" })).toBeNull();
    expect(added()).toEqual([]);
    expect(document.activeElement).toBe(addBtn);
  });

  it("shows Compiling kernels… while compiling_kernels load step is active", async () => {
    api.getLocalAi.mockResolvedValue(view([], {}));
    api.onLocalModelLoad.mockImplementation(trackModelLoadListener);
    render(<LocalAi />);
    await waitFor(() => expect(modelLoadEvents.length).toBeGreaterThan(0));
    modelLoadEvent({
      phase: "compiling_kernels",
      model: "Gemma 4 E4B",
      label: "Compiling kernels…",
    });
    expect(await screen.findByText("Compiling kernels…")).toBeInTheDocument();
  });

  it("shows live model load percentage when progressPct is reported", async () => {
    api.getLocalAi.mockResolvedValue(view([], {}));
    api.onLocalModelLoad.mockImplementation(trackModelLoadListener);
    render(<LocalAi />);
    await waitFor(() => expect(modelLoadEvents.length).toBeGreaterThan(0));
    modelLoadEvent({
      phase: "loading",
      model: "Gemma 4 E4B",
      label: "Loading Gemma 4 E4B",
      progressPct: 42,
    });
    expect(await screen.findByText("Loading Gemma 4 E4B (42%)…")).toBeInTheDocument();
    const bar = screen.getByRole("progressbar");
    expect(bar).toHaveAttribute("aria-valuenow", "42");

    modelLoadEvent({
      phase: "installing_engine",
      model: "",
      label: "Waiting for local engine install…",
    });
    expect(await screen.findByText("Waiting for local engine install…")).toBeInTheDocument();
  });

  it("renders crash advice action buttons and invokes recovery actions", async () => {
    const user = userEvent.setup();
    const base = view([], {});
    const withAdvice = {
      ...base,
      loadError: "GPU backend failed",
      crashAdvice: {
        kind: "backendLoadFailed" as const,
        title: "GPU backend could not load",
        detail: "Install vulkan-radeon and rescan.",
        actions: [
          { kind: "switchToVulkan" as const, label: "Get standard Vulkan engine" },
          { kind: "rescanHardware" as const, label: "Rescan hardware" },
          { kind: "runOnCpu" as const, label: "Run on CPU" },
        ],
      },
    };
    api.getLocalAi.mockResolvedValue(withAdvice);
    api.saveLocalAi.mockResolvedValue({ ...base, crashAdvice: null, loadError: null });
    render(<LocalAi />);
    expect(await screen.findByRole("alert", { name: "GPU backend could not load" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Run on CPU" }));
    await waitFor(() =>
      expect(api.saveLocalAi).toHaveBeenCalledWith(
        expect.objectContaining({
          manual: expect.objectContaining({ ngl: 0 }),
        }),
        true,
      ),
    );
  });

  it("moves the bar on background upgrade progress and re-reads the page once it ends", async () => {
    api.getLocalAi.mockResolvedValue({ ...PROFILES["8 GB GPU"], engine: READY });
    render(<LocalAi />);
    await screen.findByText(/llama-server is ready at/);
    for (let i = 1; i <= 100; i++) {
      engineEvent({
        state: "ready",
        progress: { done: i, total: 200, verifying: false, line: `Downloading engine b13695: ${i} of 200 MB` },
        error: null,
        message: null,
      });
    }
    expect(screen.getByRole("progressbar", { name: "Local engine download progress" })).toHaveAttribute(
      "aria-valuenow",
      "50",
    );
    expect(api.getLocalAi).toHaveBeenCalledTimes(1);
    engineEvent({ state: "ready", progress: null, error: null, message: "Installed llama.cpp b13695" });
    await waitFor(() => expect(screen.queryByText(/Downloading engine/)).toBeNull());
    expect(api.getLocalAi).toHaveBeenCalledTimes(2);
  });

  it("offers no Keep loaded switch while a model is pinned", async () => {
    const base = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      config: config({ preferredModel: IDS["Gemma 4 E4B"] }),
      running: { ...base.running, loaded: true, keptLoaded: true, dynamic: false },
    });
    render(<LocalAi />);
    const rows = await screen.findByLabelText("Running now");
    expect(within(rows).getByRole("button", { name: "Turn on Dynamic" })).toBeInTheDocument();
    expect(within(rows).queryByRole("button", { name: "Let it unload" })).toBeNull();
    expect(within(rows).queryByRole("button", { name: "Keep loaded" })).toBeNull();
  });

  it("doesn't confirm a Keep loaded change the backend didn't make", async () => {
    const base = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue(base);
    api.setLocalKeepLoaded.mockResolvedValue({ ...base });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Keep loaded" }));
    expect(await screen.findByText("Keep loaded didn't change.")).toHaveClass("error");
    expect(screen.queryByText("Model will stay loaded.")).toBeNull();
  });

  it.each([false, true])("shows Auto after Turn on Dynamic clears a pin (unsaved edits: %s)", async (edited) => {
    const base = PROFILES["8 GB GPU"];
    api.getLocalAi.mockResolvedValue({
      ...base,
      config: config({ preferredModel: IDS["Gemma 4 E4B"] }),
      running: { ...base.running, dynamic: false },
    });
    api.setLocalDynamic.mockResolvedValue({ ...base, config: config() });
    api.saveLocalAi.mockResolvedValue(base);
    render(<LocalAi />);
    await openAdvanced();
    if (edited) {
      await userEvent.type(screen.getByLabelText("Context"), "8192");
      await userEvent.selectOptions(screen.getByLabelText("KV cache"), "q4");
    }
    await userEvent.click(screen.getByRole("button", { name: "Turn on Dynamic" }));
    await screen.findByRole("button", { name: "Turn off Dynamic" });
    expect(screen.getByRole("combobox", { name: "Local model" })).toHaveValue("");
    await userEvent.click(screen.getByRole("button", { name: "Save local AI" }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(
      config(edited ? { manual: { ...config().manual, ctx: 8192, kv: "q4" } } : {}),
    );
  });

  function crashed(preferredModel: string): LocalAiView {
    return {
      ...PROFILES["8 GB GPU"],
      engine: READY,
      config: config({ preferredModel }),
      loadError: "GPU hang",
      crashAdvice: {
        kind: "gpuDriverReset",
        title: "Graphics driver reset while running",
        detail: "The GPU stopped responding.",
        actions: [
          { kind: "lowerContext", label: "Lower context & retry" },
          { kind: "moreExpertsInRam", label: "Keep more layers in RAM" },
          { kind: "runOnCpu", label: "Run on CPU" },
          { kind: "switchToVulkan", label: "Use standard Vulkan engine" },
          { kind: "retryStart", label: "Try again" },
        ],
      },
    };
  }

  it.each([
    [IDS["Gemma 4 E4B"], "Run on CPU", { ngl: 0 }, "Switched to CPU mode (GPU layers set to 0). The model is loaded."],
    ["", "Run on CPU", { ngl: 0 }, "Switched to CPU mode (GPU layers set to 0). The model is loaded."],
    ["", "Lower context & retry", { ctx: 8192 }, "Context lowered to 8192. The model is loaded."],
    ["", "Keep more layers in RAM", { nCpuMoe: 4 }, "Moved 4 MoE layers to RAM. The model is loaded."],
    ["", "Try again", {}, "The model is loaded."],
  ])("reloads the model from the crash card (pin '%s', %s)", async (pin, label, over, said) => {
    const before = crashed(pin);
    const fixed = config({ preferredModel: pin, manual: { ...config().manual, ...over } });
    api.getLocalAi.mockResolvedValue(before);
    api.saveLocalAi.mockResolvedValue({
      ...before,
      config: fixed,
      loadError: null,
      crashAdvice: null,
      running: { ...before.running, loaded: true },
    });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: label }));
    expect(api.saveLocalAi).toHaveBeenCalledWith(fixed, true);
    expect(await screen.findByText(said)).toBeInTheDocument();
    expect(screen.queryByRole("alert", { name: "Graphics driver reset while running" })).toBeNull();
    expect(api.setLocalPreferred).not.toHaveBeenCalled();
  });

  it("keeps the crash card and reports the error when the reload fails again", async () => {
    const before = crashed("");
    api.getLocalAi.mockResolvedValue(before);
    api.saveLocalAi.mockResolvedValue({ ...before, loadError: "still failing" });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Run on CPU" }));
    expect(await screen.findByText("still failing")).toHaveClass("error");
    expect(screen.getByRole("alert", { name: "Graphics driver reset while running" })).toBeInTheDocument();
  });

  it("asks for the standard engine from the crash card and reloads once it is installed", async () => {
    const before = crashed("");
    api.getLocalAi.mockResolvedValue(before);
    api.startLocalEngineDownload.mockResolvedValue({
      ...READY,
      progress: { done: 0, total: 100, verifying: false, line: "Downloading engine b13695: 0 of 100 MB" },
    });
    api.saveLocalAi.mockResolvedValue({
      ...before,
      loadError: null,
      crashAdvice: null,
      running: { ...before.running, loaded: true },
    });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Use standard Vulkan engine" }));
    expect(api.startLocalEngineDownload).toHaveBeenCalledWith(true);
    await screen.findByText(/Downloading engine b13695/);
    expect(api.saveLocalAi).not.toHaveBeenCalled();
    api.getLocalAi.mockResolvedValue({ ...before, loadError: null, crashAdvice: null });
    engineEvent({ state: "ready", progress: null, error: null, message: "Installed llama.cpp b13695" });
    expect(await screen.findByText("The model is loaded.")).toBeInTheDocument();
    expect(api.saveLocalAi).toHaveBeenCalledWith(config(), true);
  });

  it.each([
    ["fails", "download failed"],
    ["is cancelled", null],
  ])("doesn't reload when the engine the crash card asked for %s", async (_, error) => {
    const before = crashed("");
    api.getLocalAi.mockResolvedValue(before);
    api.startLocalEngineDownload.mockResolvedValue({
      ...READY,
      progress: { done: 0, total: 100, verifying: false, line: "Downloading engine b13695: 0 of 100 MB" },
    });
    render(<LocalAi />);
    await userEvent.click(await screen.findByRole("button", { name: "Use standard Vulkan engine" }));
    await screen.findByText(/Downloading engine b13695/);
    engineEvent({ state: "ready", progress: null, error, message: error ?? "Cancelled" });
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalledTimes(2));
    api.getLocalAi.mockResolvedValue({ ...before, loadError: null, crashAdvice: null });
    engineEvent({ state: "ready", progress: null, error: null, message: "Installed llama.cpp b13695" });
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalledTimes(3));
    expect(api.saveLocalAi).not.toHaveBeenCalled();
  });

  it("updates the engine from a model-load crash card and says when it is current", async () => {
    const user = userEvent.setup();
    const base = view([], {});
    api.getLocalAi.mockResolvedValue({
      ...base,
      loadError: "failed to load model",
      crashAdvice: {
        kind: "modelLoadFailed" as const,
        title: "This model needs a newer engine",
        detail: "Update the engine.",
        actions: [{ kind: "updateEngine" as const, label: "Update engine" }],
      },
    });
    api.startLocalEngineDownload.mockResolvedValue({ ...base.engine, state: "ready", progress: null });
    render(<LocalAi />);
    const card = await screen.findByRole("alert", { name: "This model needs a newer engine" });
    await user.click(within(card).getByRole("button", { name: "Update engine" }));
    expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("The engine is already up to date.")).toBeInTheDocument();
  });

  it("shows the refused-task switch among its cards, once the PC has been read", async () => {
    const base = PROFILES["8 GB GPU"];
    let answer!: (view: typeof base) => void;
    api.getLocalAi.mockReturnValue(new Promise((done) => (answer = done)));
    render(<LocalAi refusedTasks={<p>Refused tasks card</p>} />);
    expect(screen.getByText("Reading this PC's hardware…")).toBeInTheDocument();
    expect(screen.queryByText("Refused tasks card")).toBeNull();

    act(() => answer(base));
    await waitFor(() => expect(screen.queryByText("Reading this PC's hardware…")).toBeNull());
    expect(screen.getAllByText("Refused tasks card")).toHaveLength(1);
    expect(screen.getByText("Refused tasks card").closest(".settings-cards")).not.toBeNull();
  });

  it("still offers the refused-task switch when the PC can't be read", async () => {
    api.getLocalAi.mockRejectedValue("No hardware report");
    render(<LocalAi refusedTasks={<p>Refused tasks card</p>} />);
    expect(await screen.findByText("No hardware report")).toBeInTheDocument();
    expect(screen.getByText("Refused tasks card")).toBeInTheDocument();
  });
});
