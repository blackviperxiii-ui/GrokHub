import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  LibraryStatus,
  LibraryView,
  LocalAiView,
  LocalEngineEvent,
} from "../../api";

const api = vi.hoisted(() => ({
  getLocalAi: vi.fn(),
  getModelLibrary: vi.fn(),
  downloadModels: vi.fn(),
  pauseModelDownloads: vi.fn(),
  startLocalEngineDownload: vi.fn(),
  cancelLocalEngineDownload: vi.fn(),
  onLocalEngineEvent: vi.fn(async (cb: (event: LocalEngineEvent) => void) => {
    engineListeners.push(cb);
    return () => undefined;
  }),
  onModelLibraryEvent: vi.fn(async (cb: (status: LibraryStatus) => void) => {
    libraryListeners.push(cb);
    return () => undefined;
  }),
}));
const engineListeners = vi.hoisted(
  () => [] as ((event: LocalEngineEvent) => void)[],
);
const libraryListeners = vi.hoisted(
  () => [] as ((status: LibraryStatus) => void)[],
);
vi.mock("../../api", () => api);

import { loadSaved, save, STORAGE_KEY } from "./localSetup";
import { useLocalSetup } from "./useLocalSetup";

const view = (engine: string) =>
  ({
    engine: { state: engine },
    status: { state: "Not set up" },
    picker: {
      selected: "gemma-e4b",
      models: [{ id: "gemma-e4b", size: "4.7 GB" }],
    },
  }) as unknown as LocalAiView;

const library = (state: string, status: Partial<LibraryStatus> = {}) =>
  ({
    tabs: [{ rows: [{ id: "gemma-e4b", state }] }],
    status: {
      job: null,
      queued: 0,
      message: null,
      errors: {},
      running: false,
      ...status,
    },
  }) as unknown as LibraryView;

const engineEvent = (event: Partial<LocalEngineEvent>) =>
  act(() => {
    for (const cb of engineListeners)
      cb({
        state: "downloading",
        progress: null,
        error: null,
        message: null,
        ...event,
      });
  });
const libraryEvent = (status: Partial<LibraryStatus>) =>
  act(() => {
    for (const cb of libraryListeners)
      cb({
        job: null,
        queued: 0,
        message: null,
        errors: {},
        running: false,
        ...status,
      });
  });

const start = () =>
  renderHook(() => useLocalSetup({ enabled: true, firstRun: true }));

beforeEach(() => {
  localStorage.clear();
  engineListeners.length = 0;
  libraryListeners.length = 0;
  for (const fn of Object.values(api))
    if (
      "mockReset" in fn &&
      fn !== api.onLocalEngineEvent &&
      fn !== api.onModelLibraryEvent
    )
      fn.mockReset();
  api.getLocalAi.mockResolvedValue(view("missing"));
  api.getModelLibrary.mockResolvedValue(library("download"));
  api.startLocalEngineDownload.mockResolvedValue({
    state: "downloading",
    error: null,
  });
  api.downloadModels.mockResolvedValue(
    library("queued", { running: true, queued: 1 }),
  );
  api.pauseModelDownloads.mockResolvedValue(undefined);
  api.cancelLocalEngineDownload.mockResolvedValue(undefined);
});

describe("useLocalSetup", () => {
  it("reads the size the welcome names", async () => {
    const { result } = start();
    expect(result.current.size).toBeUndefined();
    await waitFor(() => expect(result.current.size).toBe("4.7 GB"));
    expect(api.startLocalEngineDownload).not.toHaveBeenCalled();
    expect(api.downloadModels).not.toHaveBeenCalled();
  });

  it("does nothing until Get started: no download on its own", async () => {
    const { result } = start();
    await waitFor(() => expect(result.current.size).toBe("4.7 GB"));
    expect(result.current.phase).toEqual({ kind: "idle" });
    expect(loadSaved()).toBeNull();
  });

  it("gets the engine, then the model, with one progress number, then says ready", async () => {
    const { result } = start();
    act(() => result.current.begin());
    expect(loadSaved()).toBe("pending");
    await waitFor(() =>
      expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1),
    );
    expect(api.downloadModels).not.toHaveBeenCalled();
    engineEvent({
      progress: { done: 50, total: 100, verifying: false, line: "" },
    });
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "working", pct: 5 }),
    );
    engineEvent({ state: "ready" });
    await waitFor(() =>
      expect(api.downloadModels).toHaveBeenCalledWith(["gemma-e4b"]),
    );
    libraryEvent({
      running: true,
      job: { id: "gemma-e4b", line: "", pct: 50 },
    });
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "working", pct: 55 }),
    );
    api.getModelLibrary.mockResolvedValue(library("inUse"));
    libraryEvent({ running: false });
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "ready" }),
    );
    expect(loadSaved()).toBe("done");
  });

  it("stop pauses both downloads and Continue picks up again", async () => {
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() =>
      expect(api.startLocalEngineDownload).toHaveBeenCalled(),
    );
    act(() => result.current.stop());
    expect(result.current.phase).toEqual({ kind: "stopped" });
    expect(loadSaved()).toBe("stopped");
    expect(api.cancelLocalEngineDownload).toHaveBeenCalled();
    expect(api.pauseModelDownloads).toHaveBeenCalled();
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "stopped" }),
    );
    api.startLocalEngineDownload.mockClear();
    act(() => result.current.resume());
    expect(loadSaved()).toBe("pending");
    await waitFor(() =>
      expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1),
    );
  });

  it("Continue while the stopped attempt is still settling starts the setup again", async () => {
    const { result } = start();
    await waitFor(() => expect(result.current.size).toBe("4.7 GB"));
    let release: (v: LocalAiView) => void = () => {};
    api.getLocalAi.mockImplementationOnce(
      () => new Promise<LocalAiView>((resolve) => (release = resolve)),
    );
    act(() => result.current.begin());
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalledTimes(2));
    act(() => result.current.stop());
    expect(result.current.phase).toEqual({ kind: "stopped" });
    act(() => result.current.resume());
    expect(loadSaved()).toBe("pending");
    expect(result.current.phase).toEqual({ kind: "working", pct: null });
    expect(api.startLocalEngineDownload).not.toHaveBeenCalled();
    await act(async () => release(view("missing")));
    await waitFor(() =>
      expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1),
    );
    expect(result.current.phase).toEqual({ kind: "working", pct: null });
    expect(loadSaved()).toBe("pending");
  });

  it("Not now forgets a pending setup so the next launch does not restart it", async () => {
    api.getLocalAi.mockResolvedValue(view("ready"));
    api.downloadModels.mockResolvedValue(
      library("download", {
        errors: {
          "gemma-e4b": { step: "free space", message: "m", detail: "d" },
        },
      }),
    );
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() => expect(result.current.phase.kind).toBe("trouble"));
    expect(localStorage.getItem(STORAGE_KEY)).toBe("pending");
    act(() => result.current.dismiss());
    expect(result.current.phase).toEqual({ kind: "idle" });
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
    expect(loadSaved()).toBeNull();
  });

  it("names a full disk plainly and does not retry it", async () => {
    api.getLocalAi.mockResolvedValue(view("ready"));
    api.downloadModels.mockResolvedValue(
      library("download", {
        errors: {
          "gemma-e4b": { step: "free space", message: "m", detail: "d" },
        },
      }),
    );
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() => expect(result.current.phase.kind).toBe("trouble"));
    expect(result.current.phase).toEqual({
      kind: "trouble",
      line: "There isn't enough free space on this PC for the helper yet. Free up some room, then try again.",
      canRetry: true,
    });
  });

  it("a launch that was getting its helper carries on by itself", async () => {
    save("pending");
    api.getLocalAi.mockResolvedValue(view("ready"));
    renderHook(() => useLocalSetup({ enabled: true, firstRun: false }));
    await waitFor(() =>
      expect(api.downloadModels).toHaveBeenCalledWith(["gemma-e4b"]),
    );
  });

  it("never starts for an install that was never asked, or when disabled", async () => {
    renderHook(() => useLocalSetup({ enabled: true, firstRun: false }));
    save("pending");
    renderHook(() => useLocalSetup({ enabled: false, firstRun: false }));
    await new Promise((r) => setTimeout(r, 30));
    expect(api.downloadModels).not.toHaveBeenCalled();
    expect(api.startLocalEngineDownload).not.toHaveBeenCalled();
    expect(localStorage.getItem(STORAGE_KEY)).toBe("pending");
  });

  it("ends quietly when this PC already has a model", async () => {
    api.getLocalAi.mockResolvedValue({
      ...view("ready"),
      status: { state: "Ready" },
    });
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "ready" }),
    );
    expect(api.downloadModels).not.toHaveBeenCalled();
  });

  it("stays stopped if Stop is pressed while startLocalEngineDownload resolves with an error", async () => {
    let finish!: (value: { state: "missing"; progress: number; error: string | null }) => void;
    api.getLocalAi.mockResolvedValue(view("missing"));
    api.startLocalEngineDownload.mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() => expect(api.startLocalEngineDownload).toHaveBeenCalledTimes(1));
    act(() => result.current.stop());
    expect(result.current.phase).toEqual({ kind: "stopped" });
    await act(async () => {
      finish({ state: "missing", progress: 0, error: "network" });
      await Promise.resolve();
    });
    expect(result.current.phase).toEqual({ kind: "stopped" });
  });

  it("dismissing an in-progress setup still pauses downloads", async () => {
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() =>
      expect(api.startLocalEngineDownload).toHaveBeenCalled(),
    );
    api.pauseModelDownloads.mockClear();
    api.cancelLocalEngineDownload.mockClear();
    act(() => result.current.dismiss());
    expect(result.current.phase).toEqual({ kind: "idle" });
    expect(api.cancelLocalEngineDownload).toHaveBeenCalled();
    expect(api.pauseModelDownloads).toHaveBeenCalled();
  });

  it("dismissing the ready note does not pause a later model download", async () => {
    api.getLocalAi.mockResolvedValue({
      ...view("ready"),
      status: { state: "Ready" },
    });
    const { result } = start();
    act(() => result.current.begin());
    await waitFor(() =>
      expect(result.current.phase).toEqual({ kind: "ready" }),
    );
    api.pauseModelDownloads.mockClear();
    api.cancelLocalEngineDownload.mockClear();
    act(() => result.current.dismiss());
    expect(result.current.phase).toEqual({ kind: "idle" });
    expect(api.pauseModelDownloads).not.toHaveBeenCalled();
    expect(api.cancelLocalEngineDownload).not.toHaveBeenCalled();
  });
});
