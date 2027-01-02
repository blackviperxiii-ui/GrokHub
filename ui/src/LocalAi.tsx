import { useCallback, useEffect, useEffectEvent, useRef, useState, type ReactNode } from "react";
import { errorText } from "./errorText";
import {
  cancelLocalDrafterDownload,
  cancelLocalEngineDownload,
  checkModelFile,
  compareLocalEngines,
  getLocalAi,
  onLocalDrafterEvent,
  onLocalEngineEvent,
  onLocalModelLoad,
  rescanLocalAi,
  resetLocalAi,
  runLocalSpeedTest,
  saveLocalAi,
  setLocalDynamic,
  setPromptTidy,
  setLocalKeepLoaded,
  setLocalPreferred,
  setLocalUse,
  startLocalDrafterDownload,
  startLocalEngineDownload,
  unloadLocalModel,
  type LocalAiConfig,
  type LocalAiView,
  type LocalDraftOffer,
  type LocalDraftProgress,
  type LocalDrafterState,
  type LocalEngineEventState,
  type LocalEngineInfo,
  type LocalFileRow,
  type LocalManual,
  type LocalModelLoadEvent,
} from "./api";
import { RouteModeDial } from "./features/route-mode/RouteModeDial";
import { GpuFallbackNotice } from "./features/gpu-fallback/GpuFallback";
import { LocalHistoryPanel } from "./features/local-metrics/LocalHistory";
import { LocalMetricsPanel } from "./features/local-metrics/LocalMetrics";
import { LocalProfiler } from "./features/local-profiler/LocalProfiler";
import { ModelLibrary, type LibraryFocus } from "./ModelLibrary";
import { DownloadProgress, GlowBar, pctOf } from "./Progress";
import { Toggle } from "./Toggle";
import { useCardFocus, useModalFocus } from "./ui";
import { VoiceRouteSettings } from "./VoiceRouteSettings";
import { WakeWordSettings } from "./WakeWordSettings";
import { PRODUCT_NAME } from "./brand";
import { MemoryFix } from "./features/memory-fix/MemoryFix";
import { applyMemoryFix, type MemoryFixId } from "./features/memory-fix/memoryFixApi";
import { CrashAdviceCard } from "./features/local-crash/CrashAdviceCard";
import { DoctorPanel } from "./features/local-crash/DoctorPanel";
import type { CrashActionKind } from "./features/local-crash/types";
import "./features/fleet/Fleet.css";
import "./features/settings/Settings.css";

/** Whole percent for a download progress payload, or 0 while total is unknown. */
function downloadPct(done: number, total: number | null): number {
  if (!total || total <= 0) return 0;
  return pctOf(done / total);
}

/** Shown once per file before a model file from outside the catalog is added. */
export const MODEL_NOTICE =
  `This model isn't from ${PRODUCT_NAME}'s catalog. Third-party models can have their safety training removed. Check its license before you use it. You are responsible for what you do with it. ${PRODUCT_NAME} never recommends or downloads models from outside its catalog.`;

/** Shown once per file before a catalog build with its safety training removed is picked. */
export const ABLITERATED_NOTICE =
  "This build's safety training was removed, so it answers what a stock model would refuse. Check its license before you use it. You are responsible for what you do with it.";

/** A line under the panel: what just happened, or what went wrong. */
type NoteScope =
  | "running"
  | "localUse"
  | "tidy"
  | "engine"
  | "draft"
  | "general";

interface Note {
  text: string;
  error: boolean;
  scope?: NoteScope;
}

/** The engine button for `state`: Cancel while downloading, nothing once ready,
 * else the Get or Resume label the backend gave before the download. */
function engineButton(state: LocalEngineEventState, idle: string): string {
  if (state === "downloading") return "Cancel";
  if (state === "ready") return "";
  return idle;
}

/** Blank is Auto. `allowZero` lets GPU layers hold `0` (CPU-only). */
function numberOrNull(text: string, allowZero = false): number | null {
  const n = Number.parseInt(text, 10);
  if (!Number.isFinite(n)) return null;
  return allowZero ? (n >= 0 ? n : null) : n > 0 ? n : null;
}

function numText(n: number | null | undefined): string {
  return n === null || n === undefined ? "" : String(n);
}

function lines(text: string): string[] {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

function cleanBlockedText(err: unknown): string {
  const msg = errorText(err);
  const m = msg.match(/^Blocked:\s*(.*)$/is);
  if (!m) return msg;
  const rest = m[1].trim();
  if (!rest) return "This model file failed the safety check.";
  return rest[0] >= "a" && rest[0] <= "z" ? rest[0].toUpperCase() + rest.slice(1) : rest;
}

/** A model file found on this PC or checked from a path, offered to add. */
function FoundFile({ row, onAdd }: { row: LocalFileRow; onAdd: () => void }) {
  return (
    <li className="local-model file" aria-label={row.name}>
      <span className="local-model-name">{row.name}</span>
      {row.abliterated && <span className="badge warn">Safety training removed</span>}
      {row.thirdParty && !row.abliterated && <span className="badge">Third-party</span>}
      {row.blocked && <span className="badge warn">Not safe, skipped</span>}
      <span className="local-model-meta">
        {row.source} · {row.size} · {row.path}
      </span>
      {row.blocked ? (
        <span className="local-model-blocked" role="alert">
          {cleanBlockedText(row.blocked)}
        </span>
      ) : (
        <button type="button" className="quiet add-file" onClick={onAdd}>
          Add
        </button>
      )}
    </li>
  );
}

const READY_ENGINE: LocalEngineInfo = {
  state: "ready",
  version: "",
  sizeLabel: "",
  hint: "",
  button: "",
  progress: null,
  error: null,
};

let cachedLocalAiView: LocalAiView | null = null;

/** A Local AI switch that saves the moment it flips, apart from the Advanced form. */
type ToggleField = Pick<LocalAiConfig, "pauseForGames"> | Pick<LocalAiConfig, "autoSwitchTooSlow">;

export const RESET_ADVANCED_QUESTION =
  "Put every Advanced setting back to its default? Engine values and app lists reset, and unsaved edits here are dropped.";

/** Clears the cached UI snapshot between test runs. */
export function resetLocalAiViewCache() {
  cachedLocalAiView = null;
}

export function LocalAi({
  focus,
  onOpenStore,
  refusedTasks,
}: {
  focus?: LibraryFocus;
  onOpenStore?: () => void;
  /** The refused-task switch, shown among the cards here. */
  refusedTasks?: ReactNode;
} = {}) {
  const [view, setView] = useState<LocalAiView | null>(() => cachedLocalAiView);
  const [draft, setDraft] = useState<LocalAiConfig | null>(() => cachedLocalAiView?.config ?? null);
  const [engine, setEngine] = useState<LocalEngineInfo>(() => cachedLocalAiView?.engine ?? READY_ENGINE);
  const [draftOffer, setDraftOffer] = useState<LocalDraftOffer | null>(
    () => cachedLocalAiView?.draftOffer ?? null,
  );
  const [draftProgress, setDraftProgress] = useState<LocalDraftProgress | null>(
    () => cachedLocalAiView?.draftProgress ?? null,
  );
  const [draftState, setDraftState] = useState<LocalDrafterState | null>(null);
  /** The drafter last seen downloading, so a paused one can resume. */
  const [draftId, setDraftId] = useState<string | null>(() => cachedLocalAiView?.draftProgress?.id ?? null);
  const [filePath, setFilePath] = useState("");
  const [extraFiles, setExtraFiles] = useState<LocalFileRow[]>([]);
  const [notice, setNotice] = useState<LocalFileRow | null>(null);
  const noticeBoxRef = useRef<HTMLDivElement>(null);
  const noticeAcceptRef = useCardFocus<HTMLButtonElement>(notice);
  useModalFocus(noticeBoxRef, Boolean(notice), undefined, () => setNotice(null));
  const [note, setNote] = useState<Note | null>(null);
  const [testing, setTesting] = useState(false);
  /** Reset Advanced asks first, since it drops saved and unsaved Advanced values. */
  const [confirmReset, setConfirmReset] = useState(false);
  const [rescanning, setRescanning] = useState(false);
  const [pendingActions, setPendingActions] = useState<Record<string, boolean>>({});
  const pendingRef = useRef<Set<string>>(new Set());
  const [switchingStep, setSwitchingStep] = useState<LocalModelLoadEvent | null>(null);
  const [pendingPreferred, setPendingPreferred] = useState<string | null>(null);
  const viewRef = useRef(view);
  const pickBusyRef = useRef(false);
  const pickSeqRef = useRef(0);
  const toggleQueueRef = useRef<Promise<void>>(Promise.resolve());
  useEffect(() => {
    viewRef.current = view;
  }, [view]);
  const [liveLoadStep, setLiveLoadStep] = useState<LocalModelLoadEvent | null>(null);
  const [allow, setAllow] = useState(() => cachedLocalAiView?.config.manual.allowApps.join("\n") ?? "");
  const [deny, setDeny] = useState(() => cachedLocalAiView?.config.manual.denyApps.join("\n") ?? "");
  const [nglText, setNglText] = useState(() => numText(cachedLocalAiView?.config.manual.ngl));
  const [ctxText, setCtxText] = useState(() => numText(cachedLocalAiView?.config.manual.ctx));
  const [threadsText, setThreadsText] = useState(() => numText(cachedLocalAiView?.config.manual.threads));
  const [idleText, setIdleText] = useState(() =>
    cachedLocalAiView ? String(cachedLocalAiView.config.manual.idleMinutes) : "20",
  );
  /** The Get or Resume label to show again once a download stops. */
  const idleButton = useRef("");

  const show = useCallback((next: LocalAiView) => {
    cachedLocalAiView = next;
    setView(next);
    setDraft(next.config);
    setEngine(next.engine);
    if (next.engine.state !== "downloading") idleButton.current = next.engine.button;
    setDraftOffer(next.draftOffer);
    setDraftProgress(next.draftProgress);
    setDraftId(next.draftProgress?.id ?? null);
    setDraftState(null);
    setAllow(next.config.manual.allowApps.join("\n"));
    setDeny(next.config.manual.denyApps.join("\n"));
    setNglText(numText(next.config.manual.ngl));
    setCtxText(numText(next.config.manual.ctx));
    setThreadsText(numText(next.config.manual.threads));
    setIdleText(String(next.config.manual.idleMinutes));
  }, []);

  /** Takes a fresh view but leaves the form, and its unsaved edits, as it is. */
  const keepForm = (next: LocalAiView) => {
    cachedLocalAiView = next;
    setView(next);
    setEngine(next.engine);
    setDraftOffer(next.draftOffer);
    setDraftProgress(next.draftProgress);
  };

  const tell = (text: string, scope: NoteScope = "general") =>
    setNote({ text, error: false, scope });
  const fail = (err: unknown, scope: NoteScope = "general") =>
    setNote({ text: errorText(err), error: true, scope });

  async function runAction(key: string, work: () => Promise<void>) {
    if (pendingRef.current.has(key)) return;
    pendingRef.current.add(key);
    setPendingActions((prev) => ({ ...prev, [key]: true }));
    try {
      await work();
    } finally {
      pendingRef.current.delete(key);
      setPendingActions((prev) => {
        if (!prev[key]) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
    }
  }

  const isFormEdited = (base: LocalAiConfig) =>
    draft !== base ||
    allow !== base.manual.allowApps.join("\n") ||
    deny !== base.manual.denyApps.join("\n") ||
    nglText !== numText(base.manual.ngl) ||
    ctxText !== numText(base.manual.ctx) ||
    threadsText !== numText(base.manual.threads) ||
    idleText !== String(base.manual.idleMinutes);

  // Runs each time this section shows. With unsaved edits the form stays as it
  // is and only the status refreshes.
  const refresh = useEffectEvent((next: LocalAiView) => {
    const base = view?.config;
    const edited = base !== undefined && isFormEdited(base);
    if (!edited) return show(next);
    keepForm(next);
  });
  const [libraryChanges, setLibraryChanges] = useState(0);
  useEffect(() => {
    if (libraryChanges === 0) return;
    let active = true;
    void getLocalAi()
      .then((next) => {
        if (active) refresh(next);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [libraryChanges]);

  /** Saves a crash-card fix and loads the model again with it. */
  function reloadWith(next: LocalAiConfig, said = "") {
    return runAction("crashFix", async () => {
      setNote(null);
      try {
        const after = await saveLocalAi(next, true);
        show(after);
        if (after.loadError) {
          fail(after.loadError);
          return;
        }
        const result = after.running.loaded ? "The model is loaded." : "The model loads with the next reply.";
        tell(said ? `${said} ${result}` : result);
      } catch (err) {
        fail(cleanBlockedText(err));
      }
    });
  }
  /** The crash-card action waiting for an engine download to end. */
  const afterEngine = useRef<"switchToVulkan" | "updateEngine" | null>(null);
  const engineEnded = useEffectEvent((next: LocalAiView, installed: boolean) => {
    const waited = afterEngine.current;
    afterEngine.current = null;
    if (!waited || !installed) return;
    // A cancelled download leaves the old engine, and this action, in place.
    if (waited === "switchToVulkan" && next.crashAdvice?.actions.some((a) => a.kind === waited)) return;
    void reloadWith(next.config);
  });
  const checkedEngineOnOpen = useRef(false);
  useEffect(() => {
    let active = true;
    getLocalAi().then(
      (next) => {
        refresh(next);
        if (
          !active ||
          checkedEngineOnOpen.current ||
          !next.engine.needsUpdate ||
          next.engine.progress ||
          next.engine.state === "downloading"
        ) {
          return;
        }
        checkedEngineOnOpen.current = true;
        startLocalEngineDownload().then(
          (started) => {
            if (started.state !== "downloading") idleButton.current = started.button;
            setEngine(started);
          },
          (err: unknown) => setNote({ text: errorText(err), error: true, scope: "engine" }),
        );
      },
      (err: unknown) => setNote({ text: errorText(err), error: true }),
    );
    return () => {
      active = false;
    };
  }, []);

  const retry = () => {
    setNote(null);
    void getLocalAi().then(show, fail);
  };

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onLocalEngineEvent((event) => {
      setEngine((now) => ({
        ...now,
        state: event.state,
        progress: event.progress,
        error: event.error,
        button: engineButton(event.state, idleButton.current),
      }));
      if (event.message) {
        setNote({ text: event.message, error: event.error !== null, scope: "engine" });
      }
      // A background upgrade reports progress as "ready" too; only the end has none.
      if ((event.state === "ready" || event.state === "missing") && !event.progress) {
        const installed = event.state === "ready" && !event.error;
        void getLocalAi().then((next) => {
          refresh(next);
          engineEnded(next, installed);
        }).catch(() => {
          afterEngine.current = null;
        });
      }
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [show]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onLocalModelLoad?.((event) => {
      if ((event.phase as string) === "gpu_fallback") {
        return;
      }
      if (event.phase === "idle") {
        setLiveLoadStep(null);
      } else {
        setLiveLoadStep(event);
      }
    })?.then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onLocalDrafterEvent((event) => {
      setDraftProgress(event.progress);
      if (event.progress) setDraftId(event.progress.id);
      setDraftState(event.state);
      if (event.message) {
        setNote({ text: event.message, error: event.error !== null, scope: "draft" });
      }
      if (event.state !== "downloading") {
        void getLocalAi().then((next) => refresh(next)).catch(() => undefined);
      }
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [show]);

  const noteClass = `note local-note${note?.error ? " error" : ""}`;

  if (!view || !draft) {
    return (
      <section className="local-ai" aria-label="Local AI">
        {/* Not while reading: the card would remount among the others and drop
            the focus a Settings search just put on it. */}
        {note?.error && refusedTasks && <div className="settings-cards">{refusedTasks}</div>}
        <div className="local-empty-state">
          <p className={noteClass} role="status">
            {note?.text ?? "Reading this PC's hardware…"}
          </p>
          {note?.error && (
            <div className="card-buttons">
              <button type="button" className="quiet" onClick={retry}>
                Try again
              </button>
            </div>
          )}
        </div>
      </section>
    );
  }

  const config = draft;
  /** Only the selector and Dynamic change the pin, so the form never holds it. */
  const pinned = view.config.preferredModel || "";
  const manual = config.manual;
  const set = (over: Partial<LocalAiConfig>) => setDraft({ ...config, ...over });
  const setManual = (over: Partial<LocalManual>) =>
    setDraft({ ...config, manual: { ...manual, ...over } });
  const addPath = (path: string, seen: string[] = config.noticeSeen) =>
    set({ ownFiles: [...config.ownFiles.filter((f) => f !== path), path], noticeSeen: seen });
  const removePath = (path: string) => set({ ownFiles: config.ownFiles.filter((f) => f !== path) });

  function addFile(row: LocalFileRow) {
    if (row.blocked) {
      fail(cleanBlockedText(row.blocked));
      return;
    }
    if (row.needsNotice && !config.noticeSeen.includes(row.path)) {
      setNotice(row);
      return;
    }
    addPath(row.path);
  }

  function acceptNotice() {
    if (!notice) return;
    addPath(notice.path, [...config.noticeSeen, notice.path]);
    setNotice(null);
  }

  async function checkFile() {
    try {
      const row = await checkModelFile(filePath.trim());
      setExtraFiles((rows) => [...rows.filter((r) => r.path !== row.path), row]);
      setNote(null);
      setFilePath("");
      addFile(row);
    } catch (err) {
      fail(cleanBlockedText(err));
    }
  }

  async function save() {
    try {
      show(
        await saveLocalAi({
          ...config,
          preferredModel: pinned,
          manual: {
            ...manual,
            ngl: numberOrNull(nglText, true),
            ctx: numberOrNull(ctxText),
            threads: numberOrNull(threadsText),
            idleMinutes: numberOrNull(idleText) ?? 1,
            allowApps: lines(allow),
            denyApps: lines(deny),
          },
        }),
      );
      tell("Local AI saved.");
    } catch (err) {
      fail(cleanBlockedText(err));
    }
  }

  async function reset() {
    setConfirmReset(false);
    try {
      show(await resetLocalAi());
      tell("Advanced settings are back to their defaults.");
    } catch (err) {
      fail(cleanBlockedText(err));
    }
  }

  function dynamic(on: boolean) {
    return runAction("dynamic", async () => {
      try {
        setView(await setLocalDynamic(on));
        tell(
          on
            ? "Dynamic is on: each task gets the model best at it."
            : "Dynamic is off: one model answers every task.",
          "running",
        );
      } catch (err) {
        fail(cleanBlockedText(err), "running");
      }
    });
  }

  function switchLocal(on: boolean) {
    return runAction("localUse", async () => {
      try {
        setView(await setLocalUse(on));
        tell(
          on
            ? "Local AI is on for this computer."
            : "Local AI is off: nothing runs on the on-device model.",
          "localUse",
        );
      } catch (err) {
        fail(cleanBlockedText(err), "localUse");
      }
    });
  }

  function tidy(on: boolean) {
    return runAction("tidy", async () => {
      try {
        setView(await setPromptTidy(on));
        tell(
          on
            ? "Typo tidy is on: the on-device model fixes typos while it's loaded."
            : "Typo tidy is off: your messages go as you type them.",
          "tidy",
        );
      } catch (err) {
        fail(cleanBlockedText(err), "tidy");
      }
    });
  }

  function keepLoaded(on: boolean) {
    return runAction("keepLoaded", async () => {
      try {
        const next = await setLocalKeepLoaded(on);
        setView(next);
        if (next.running.keptLoaded !== on) {
          fail("Keep loaded didn't change.", "running");
          return;
        }
        tell(on ? "Model will stay loaded." : "Model can unload when idle.", "running");
      } catch (err) {
        fail(cleanBlockedText(err), "running");
      }
    });
  }

  async function pickModel(preferred: string) {
    if (pickBusyRef.current) return;
    pickBusyRef.current = true;
    const seq = ++pickSeqRef.current;
    if (preferred) {
      const nextName =
        viewRef.current?.modelChoices.find((c) => c.id === preferred)?.name ||
        preferred.split(/[/\\]/).pop() ||
        preferred;
      const loadedName = viewRef.current?.running.loaded ? viewRef.current.status.model : "";
      setPendingPreferred(preferred);
      setSwitchingStep(
        loadedName && loadedName !== nextName
          ? { phase: "unloading", model: loadedName, label: `Unloading ${loadedName}` }
          : { phase: "loading", model: nextName, label: `Loading ${nextName}` },
      );
    } else {
      setPendingPreferred("");
    }
    try {
      setNote(null);
      const next = await setLocalPreferred(preferred);
      if (seq !== pickSeqRef.current) return;
      show(next);
      if (!preferred) {
        tell("Auto routing is back on.");
      } else if (next.loadError) {
        fail(next.loadError);
      } else if (!next.loadingModel && next.running.loaded) {
        const chosen = next.forcedLabel || preferred;
        if (!next.forcedLabel || next.status.model === next.forcedLabel) {
          tell(`Local: ${chosen} is loaded and replaces online models.`);
        } else {
          tell(`Saved ${chosen}; it will switch on your next local reply.`);
        }
      } else if (!next.loadingModel && !next.running.loaded) {
        fail(`Could not load ${next.forcedLabel || preferred}.`);
      }
    } catch (err) {
      if (seq === pickSeqRef.current) fail(cleanBlockedText(err));
    } finally {
      pickBusyRef.current = false;
      if (seq === pickSeqRef.current) {
        setSwitchingStep(null);
        setPendingPreferred(null);
      }
    }
  }

  function fixMemory(fix: MemoryFixId) {
    return runAction("memoryFix", async () => {
      try {
        const next = await applyMemoryFix(fix);
        show(next);
        if (next.loadError) fail(next.loadError);
        else if (next.memoryFix) fail(next.memoryFix.line);
        else tell("Fixed: the model is loaded.");
      } catch (err) {
        fail(cleanBlockedText(err));
      }
    });
  }

  function handleCrashAction(kind: CrashActionKind) {
    const cur = viewRef.current?.config ?? config;
    const fix = (over: Partial<LocalManual>, said: string) =>
      void reloadWith({ ...cur, manual: { ...cur.manual, ...over } }, said);
    switch (kind) {
      case "lowerContext":
        if (view?.memoryFix) {
          void fixMemory("lowerContext");
        } else {
          const nextCtx = Math.max(4096, Math.floor((cur.manual.ctx ?? 16384) / 2));
          fix({ ctx: nextCtx }, `Context lowered to ${nextCtx}.`);
        }
        break;
      case "moreExpertsInRam":
        if (view?.memoryFix) {
          void fixMemory("moreExpertsInRam");
        } else {
          const nextMoe = (cur.manual.nCpuMoe ?? 0) + 4;
          fix({ nCpuMoe: nextMoe }, `Moved ${nextMoe} MoE layers to RAM.`);
        }
        break;
      case "switchSmallerModel":
        if (view?.memoryFix) {
          void fixMemory("smallerModel");
        } else {
          void pickModel("");
        }
        break;
      case "switchToVulkan":
      case "updateEngine":
        void updateEngine(kind);
        break;
      case "runOnCpu":
        fix({ ngl: 0 }, "Switched to CPU mode (GPU layers set to 0).");
        break;
      case "retryStart":
        void reloadWith(cur);
        break;
      case "rescanHardware":
        void rescan();
        break;
      case "backToAuto":
        void pickModel("");
        break;
      default: {
        const unhandled: never = kind;
        return unhandled;
      }
    }
  }

  function unloadNow() {
    return runAction("unloadNow", async () => {
      try {
        setView(await unloadLocalModel());
        tell(
          view?.localUse.on === false
            ? "Unloaded the model."
            : "Unloaded the model. It loads again with the next reply.",
          "running",
        );
      } catch (err) {
        fail(cleanBlockedText(err), "running");
      }
    });
  }

  async function speedTest() {
    setTesting(true);
    try {
      tell(await runLocalSpeedTest());
    } catch (err) {
      fail(cleanBlockedText(err));
    } finally {
      setTesting(false);
    }
  }

  function getEngine() {
    return runAction("engine", async () => {
      try {
        if (engine.state === "downloading") {
          await cancelLocalEngineDownload();
          tell("Cancelled the engine download.", "engine");
          return;
        }
        const started = await startLocalEngineDownload();
        if (started.state !== "downloading") idleButton.current = started.button;
        setEngine(started);
      } catch (err) {
        fail(cleanBlockedText(err), "engine");
      }
    });
  }

  /**
   * Get engine for the crash card: never cancels a download, reloads the model
   * once installed, and says when there is nothing newer.
   */
  function updateEngine(kind: "switchToVulkan" | "updateEngine") {
    return runAction("engine", async () => {
      try {
        // Set first: a download can end before this call returns.
        afterEngine.current = kind;
        const started = await (kind === "switchToVulkan"
          ? startLocalEngineDownload(true)
          : startLocalEngineDownload());
        setEngine(started);
        if (!started.progress) {
          afterEngine.current = null;
          if (started.state === "ready") tell("The engine is already up to date.");
          else fail(started.error || started.hint);
        }
      } catch (err) {
        afterEngine.current = null;
        fail(cleanBlockedText(err));
      }
    });
  }

  function compareEngines() {
    return runAction("compareEngines", async () => {
      try {
        await compareLocalEngines();
        setView(await getLocalAi());
      } catch (err) {
        fail(cleanBlockedText(err), "engine");
      }
    });
  }

  function installDraft(targetId: string) {
    return runAction("draft", async () => {
      try {
        if (draftProgress) {
          await cancelLocalDrafterDownload();
          tell("Cancelled the draft model download.", "draft");
          return;
        }
        await startLocalDrafterDownload(targetId);
      } catch (err) {
        fail(cleanBlockedText(err), "draft");
      }
    });
  }

  const s = view.status;
  const status = [s.tier, s.model, `${s.state} (${s.reason})`, s.tokS, s.memory]
    .filter(Boolean)
    .join(" · ");
  const found = [
    ...view.picker.onThisPc,
    ...extraFiles.filter((f) => !view.picker.onThisPc.some((o) => o.path === f.path)),
  ].filter((f) => !config.ownFiles.includes(f.path));
  const paused = draftState === "paused";
  const draftTarget =
    view.draftOffers.find((o) => o.id === draftId)?.targetId ??
    draftOffer?.targetId ??
    view.picker.selected;
  const draftBlock = (
    <div className="local-draft-offer" aria-label="Draft model offer">
      <h3>Draft model</h3>
      {draftOffer && <p className="note">{draftOffer.line}</p>}
      {draftProgress && (
        <DownloadProgress
          line={draftProgress.line}
          pct={downloadPct(draftProgress.done, draftProgress.total)}
          label="Draft model download progress"
          className="local-draft-progress"
        />
      )}
      <button
        type="button"
        className="quiet install-draft"
        disabled={Boolean(pendingActions.draft)}
        aria-busy={Boolean(pendingActions.draft)}
        onClick={() => void installDraft(draftTarget)}
      >
        {draftProgress
          ? "Cancel draft download"
          : paused
            ? "Resume…"
            : (draftOffer?.button ?? "Install and run draft model")}
      </button>
      {note?.scope === "draft" && (
        <p className={noteClass} role="status">
          {note.text}
        </p>
      )}
    </div>
  );

  /**
   * Saves one toggle on top of the saved config, so half-typed Advanced edits
   * are not saved with it and stay pending in the form.
   */
  function saveToggle(over: ToggleField, undo: ToggleField, message: string) {
    setDraft((now) => now && { ...now, ...over });
    const job = async () => {
      const base = viewRef.current;
      if (!base) return;
      const saved = base.config;
      const edited = isFormEdited(saved);
      try {
        const next = await saveLocalAi({ ...saved, ...over });
        viewRef.current = next;
        if (edited) keepForm(next);
        else show(next);
        tell(message);
      } catch (err) {
        setDraft((now) => now && { ...now, ...undo });
        fail(cleanBlockedText(err));
      }
    };
    const run = toggleQueueRef.current.then(job, job);
    toggleQueueRef.current = run.catch(() => undefined);
    return run;
  }

  const togglePauseForGames = (on: boolean) =>
    saveToggle(
      { pauseForGames: on },
      { pauseForGames: !on },
      on
        ? "Local AI pauses while gaming or a fullscreen app is in front."
        : "Local AI keeps running while gaming or a fullscreen app is in front.",
    );

  const toggleAutoSwitchTooSlow = (on: boolean) =>
    saveToggle(
      { autoSwitchTooSlow: on },
      { autoSwitchTooSlow: !on },
      on
        ? `${PRODUCT_NAME} switches to a faster model on disk when measured speed falls below 2 tok/s.`
        : `${PRODUCT_NAME} keeps the current model even when measured speed is below 2 tok/s.`,
    );

  async function rescan() {
    setRescanning(true);
    try {
      show(await rescanLocalAi());
    } catch (err) {
      fail(cleanBlockedText(err));
    } finally {
      setRescanning(false);
    }
  }

  return (
    <section className="local-ai" aria-label="Local AI">
      <div className="settings-cards">
        <div className="settings-group">
          <div className="local-status-row">
            <div className="local-status-summary">
              <p className="local-status">{status}</p>
              {view.hostGpu && (
                <span
                  className="fleet-pill fleet-pill--live"
                  title={`Borrowing ${view.hostGpu.hubName} (${view.hostGpu.tier} · ${view.hostGpu.model})`}
                >
                  Using Host GPU
                </span>
              )}
            </div>
            <button
              type="button"
              className="quiet local-rescan"
              onClick={() => void rescan()}
              disabled={rescanning}
            >
              {rescanning ? "Rescanning…" : "Rescan"}
            </button>
          </div>
          <div className="local-running" aria-label="Running now">
            <div className="local-running-copy">
              {view.running.lines.map((line) => (
                <p key={line} className="note">
                  {line}
                </p>
              ))}
              <p className="note">{view.running.dynamicHint}</p>
            </div>
            {(view.localUse.on || view.running.loaded) && <LocalMetricsPanel />}
            <div className="local-running-actions">
              {/* A picked model always stays loaded. */}
              {!pinned && (
                <button
                  type="button"
                  className="quiet"
                  onClick={() => void keepLoaded(!view.running.keptLoaded)}
                  disabled={!view.localUse.on || Boolean(pendingActions.keepLoaded)}
                  aria-busy={Boolean(pendingActions.keepLoaded)}
                >
                  {view.running.keptLoaded ? "Let it unload" : "Keep loaded"}
                </button>
              )}
              <button
                type="button"
                className="quiet"
                onClick={() => void dynamic(!view.running.dynamic)}
                disabled={Boolean(pendingActions.dynamic)}
                aria-busy={Boolean(pendingActions.dynamic)}
              >
                {view.running.dynamic ? "Turn off Dynamic" : "Turn on Dynamic"}
              </button>
              {view.running.loaded && (
                <button
                  type="button"
                  className="quiet"
                  onClick={() => void unloadNow()}
                  disabled={Boolean(pendingActions.unloadNow)}
                  aria-busy={Boolean(pendingActions.unloadNow)}
                >
                  Unload now
                </button>
              )}
            </div>
            {note?.scope === "running" && (
              <p className={noteClass} role="status">
                {note.text}
              </p>
            )}
            <LocalHistoryPanel />
          </div>
        </div>
        <div className="settings-group">
          <div className="local-use" role="group" aria-label="Use Local AI">
            <Toggle
              checked={view.localUse.on}
              disabled={Boolean(pendingActions.localUse)}
              onChange={(on) => void switchLocal(on)}
            >
              Use Local AI on this computer
            </Toggle>
            <p className="note">{view.localUse.hint}</p>
            {note?.scope === "localUse" && (
              <p className={noteClass} role="status">
                {note.text}
              </p>
            )}
          </div>
          <RouteModeDial />
          <div className="local-preferred" role="group" aria-label="Local model">
            <label>
              Local model
              <select
                aria-label="Local model"
                value={pendingPreferred ?? pinned}
                disabled={(!view.localUse.on && !pinned) || switchingStep !== null}
                onChange={(e) => void pickModel(e.target.value)}
              >
                <option value="">Auto</option>
                {pinned &&
                  !view.modelChoices.some((c) => c.id === pinned) && (
                    <option value={pinned}>
                      {view.forcedLabel || pinned}
                    </option>
                  )}
                {view.modelChoices.map((choice) => (
                  <option key={choice.id} value={choice.id}>
                    {choice.name}
                  </option>
                ))}
              </select>
            </label>
            <p className="note">
              Auto keeps normal routing. Picking a model force-loads it and uses it
              everywhere instead of online models.
            </p>
            {(() => {
              const activeLoadStep = liveLoadStep ?? switchingStep ?? view.loadingStep ?? null;
              const isLoadingModel =
                view.loadingModel ||
                switchingStep !== null ||
                (liveLoadStep !== null && liveLoadStep.phase !== "idle");
              if (!isLoadingModel) return null;
              const pct =
                typeof activeLoadStep?.progressPct === "number" &&
                Number.isFinite(activeLoadStep.progressPct)
                  ? Math.min(100, Math.max(0, Math.round(activeLoadStep.progressPct)))
                  : null;
              const baseStatusText = activeLoadStep?.label
                ? activeLoadStep.label.endsWith("…")
                  ? activeLoadStep.label
                  : `${activeLoadStep.label}…`
                : "Loading the selected local model…";
              const loadStatusText =
                pct !== null && !baseStatusText.includes("%")
                  ? `${baseStatusText.replace(/…$/, "")} (${pct}%)…`
                  : baseStatusText;
              const loadFrac =
                pct !== null
                  ? pct / 100
                  : activeLoadStep?.phase === "unloading"
                    ? 0.25
                    : activeLoadStep?.phase === "installing_engine"
                      ? 0.35
                      : activeLoadStep?.phase === "compiling_kernels"
                        ? 0.8
                        : activeLoadStep?.phase === "warming_up"
                          ? 0.95
                          : 0.65;
              return (
                <div className="local-preferred-progress">
                  <GlowBar
                    frac={loadFrac}
                    label={loadStatusText}
                    tone="progress"
                  />
                  <p className="note local-preferred-loading" role="status">
                    {loadStatusText}
                  </p>
                </div>
              );
            })()}
            {view.crashAdvice ? (
              <CrashAdviceCard
                advice={view.crashAdvice}
                busy={Boolean(pendingActions.crashFix || pendingActions.memoryFix || pendingActions.engine)}
                onAction={handleCrashAction}
              />
            ) : (
              view.loadError && (
                <div className="local-preferred-error" role="alert">
                  <p className="note error">{view.loadError}</p>
                  <button type="button" className="quiet" onClick={() => void pickModel("")}>
                    Back to Auto
                  </button>
                </div>
              )
            )}
            {view.memoryFix && (
              <MemoryFix
                offer={view.memoryFix}
                busy={Boolean(pendingActions.memoryFix)}
                onFix={(fix) => void fixMemory(fix)}
              />
            )}
            {view.forcedLabel && !view.loadError && (
              <p className="note local-forced-chip" aria-label={`Local: ${view.forcedLabel}`}>
                Local: {view.forcedLabel}
                {view.running.loaded && view.status.model !== view.forcedLabel ? " (pending)" : ""}
              </p>
            )}
          </div>
        </div>
        <div className="settings-group">
          <div className="local-tidy" role="group" aria-label="Typo tidy">
            <Toggle
              checked={view.tidy.on}
              disabled={(!view.tidy.available && !view.tidy.on) || Boolean(pendingActions.tidy)}
              onChange={(on) => void tidy(on)}
            >
              Tidy typos on this computer (can change wording)
            </Toggle>
            <p className="note">{view.tidy.hint}</p>
            {note?.scope === "tidy" && (
              <p className={noteClass} role="status">
                {note.text}
              </p>
            )}
          </div>
          <Toggle checked={config.pauseForGames} onChange={(on) => void togglePauseForGames(on)}>
            Pause while gaming or a fullscreen app is in front
          </Toggle>
          <Toggle checked={config.autoSwitchTooSlow} onChange={(on) => void toggleAutoSwitchTooSlow(on)}>
            Switch to a faster model when this one is too slow
          </Toggle>
        </div>
        <div className="settings-stack">
          <div className="local-engine" aria-label="Local engine">
            <h3>Local engine</h3>
            <GpuFallbackNotice view={view} />
            {view.doctor && <DoctorPanel doctor={view.doctor} />}
            <p className="note">{engine.hint || "Checking the local engine…"}</p>
            {engine.progress && (
              <DownloadProgress
                line={engine.progress.line}
                pct={downloadPct(engine.progress.done, engine.progress.total)}
                label="Local engine download progress"
                className="local-engine-progress"
              />
            )}
            {engine.error && (
              <p className="note error local-engine-error" role="status">
                {engine.error}
              </p>
            )}
            {engine.button && (
              <button
                type="button"
                className="quiet get-engine"
                disabled={Boolean(pendingActions.engine)}
                aria-busy={Boolean(pendingActions.engine)}
                onClick={() => void getEngine()}
              >
                {engine.button}
              </button>
            )}
            {view.engineCompare && (
              <>
                <p className="note" role="status">
                  {view.engineCompare}
                </p>
                <button
                  type="button"
                  className="quiet"
                  disabled={!view.localUse.on || Boolean(pendingActions.compareEngines)}
                  aria-busy={Boolean(pendingActions.compareEngines)}
                  onClick={() => void compareEngines()}
                >
                  {pendingActions.compareEngines ? "Comparing…" : "Compare Vulkan and ROCm"}
                </button>
              </>
            )}
            {note?.scope === "engine" && (
              <p className={noteClass} role="status">
                {note.text}
              </p>
            )}
          </div>
          <LocalProfiler
            enabled={view.localUse.on}
            revision={`${view.config.preferredModel ?? ""}:${engine.state}:${view.modelChoices.length}:${JSON.stringify(view.config.manual)}`}
            onChanged={() => void getLocalAi().then(keepForm).catch(() => undefined)}
          />
          <VoiceRouteSettings />
        </div>
        <WakeWordSettings />
        {(refusedTasks || onOpenStore || view.limits.length > 0) && (
          <div className="settings-stack">
            {refusedTasks}
            {onOpenStore && (
              <div className="card store-link-card" aria-label="Skill & pack store">
                <div className="skill-row-head">
                  <div>
                    <div className="card-title">Skill &amp; pack store</div>
                    <div className="card-status">
                      Browse verified skills, workflow packs, and offline knowledge packs.
                    </div>
                  </div>
                  <button type="button" className="quiet" onClick={onOpenStore}>
                    Open skill &amp; pack store
                  </button>
                </div>
              </div>
            )}
            {view.limits.length > 0 && (
              <div className="local-limits">
                <p className="note">Detection is limited on this PC:</p>
                <ul>
                  {view.limits.map((l) => (
                    <li key={l} className="note">
                      {l}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}
      </div>
      {/* A running download keeps its progress and Cancel in view. */}
      {(draftProgress || paused) && draftBlock}
      <details className="local-advanced">
        <summary>Advanced</summary>
        <div className="local-manual">
          <p className="note">
            Auto picks the model for this PC. These settings only change how it runs.
          </p>
          <h3>Your model files</h3>
          <p className="note">
            Auto loads the first added file that is on disk when no downloaded model is on this PC.
          </p>
          {config.ownFiles.length > 0 && (
            <ul aria-label="Added model files">
              {config.ownFiles.map((path) => {
                // Ollama names its files by hash; show the model's name.
                const known = /^sha256-[0-9a-f]{64}$/i.test(fileName(path))
                  ? ([...view.picker.onThisPc, ...extraFiles].find((f) => f.path === path) ??
                    view.modelChoices?.find((c) => c.id === path))
                  : undefined;
                const name = known?.name ?? fileName(path);
                return (
                  <li key={path} className="local-model file" aria-label={name}>
                    <span className="local-model-name">{name}</span>
                    <span className="local-model-meta">{path}</span>
                    <button type="button" className="quiet remove-file" onClick={() => removePath(path)}>
                      Remove
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {found.length > 0 && (
            <div className="local-bucket files">
              <h4>On this PC</h4>
              <ul aria-label="On this PC">
                {found.map((row) => (
                  <FoundFile key={row.path} row={row} onAdd={() => addFile(row)} />
                ))}
              </ul>
            </div>
          )}
          <div className="local-file">
            <input
              aria-label="Model file path"
              placeholder="/path/to/model.gguf"
              value={filePath}
              onChange={(e) => setFilePath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && filePath.trim()) {
                  e.preventDefault();
                  void checkFile();
                }
              }}
            />
            <button
              type="button"
              className="quiet use-file"
              onClick={checkFile}
              disabled={!filePath.trim()}
            >
              Add a model file
            </button>
          </div>
          {notice && (
            <div ref={noticeBoxRef} className="notice" role="alertdialog" aria-label="About this model">
              <p>
                <strong>{notice.name}</strong>
              </p>
              <p>{notice.thirdParty ? MODEL_NOTICE : ABLITERATED_NOTICE}</p>
              <div className="card-buttons">
                <button ref={noticeAcceptRef} type="button" className="accept" onClick={acceptNotice}>
                  I understand
                </button>
                <button type="button" className="quiet" onClick={() => setNotice(null)}>
                  Cancel
                </button>
              </div>
            </div>
          )}
          <h3>Engine</h3>
          <div className="local-grid">
            <label>
              GPU layers
              <input
                inputMode="numeric"
                placeholder="Auto"
                value={nglText}
                onChange={(e) => setNglText(e.target.value)}
              />
            </label>
            <label>
              Context
              <input
                inputMode="numeric"
                placeholder="Auto"
                value={ctxText}
                onChange={(e) => setCtxText(e.target.value)}
              />
            </label>
            <label>
              Threads
              <input
                inputMode="numeric"
                placeholder={`Auto (up to ${view.maxThreads})`}
                value={threadsText}
                onChange={(e) => setThreadsText(e.target.value)}
              />
            </label>
            <label>
              KV cache
              <select value={manual.kv} onChange={(e) => setManual({ kv: e.target.value })}>
                <option value="auto">Auto</option>
                <option value="q8">Q8</option>
                <option value="q4">Q4</option>
              </select>
            </label>
            {(view.numaNodes ?? 1) > 1 && (
              <label>
                {`NUMA (${view.numaNodes} memory nodes)`}
                <select
                  value={manual.numa ?? "auto"}
                  onChange={(e) => setManual({ numa: e.target.value })}
                >
                  <option value="auto">Engine default</option>
                  <option value="distribute">Spread over every node</option>
                  <option value="isolate">Stay on one node</option>
                </select>
              </label>
            )}
            <label>
              Unload after idle (minutes)
              <input
                inputMode="numeric"
                value={idleText}
                disabled={view.running.keptLoaded || manual.neverUnload}
                onChange={(e) => setIdleText(e.target.value)}
              />
            </label>
          </div>
          {view.canSplitGpus && (
            <Toggle
              checked={manual.splitGpus !== false}
              onChange={(on) => setManual({ splitGpus: on })}
            >
              Split a model across graphics cards
            </Toggle>
          )}
          <h3>Apps</h3>
          <label>
            Never pause for these apps (one per line)
            <textarea rows={2} value={allow} onChange={(e) => setAllow(e.target.value)} />
          </label>
          <label>
            Always pause for these apps (one per line)
            <textarea rows={2} value={deny} onChange={(e) => setDeny(e.target.value)} />
          </label>
          <button type="button" className="quiet" onClick={speedTest} disabled={testing || !view.localUse.on}>
            {testing ? "Testing…" : "Re-run speed test"}
          </button>
          {!draftProgress && !paused && draftOffer && draftBlock}
          <div className="card-buttons">
            <button type="button" className="save-local" onClick={save}>
              Save local AI
            </button>
            <button type="button" className="quiet reset-local" onClick={() => setConfirmReset(true)}>
              Reset Advanced
            </button>
          </div>
          {confirmReset && (
            <div
              className="card-buttons reset-local-confirm"
              role="group"
              aria-label={RESET_ADVANCED_QUESTION}
              onKeyDown={(e) => {
                if (e.key === "Escape") setConfirmReset(false);
              }}
            >
              <p className="note">{RESET_ADVANCED_QUESTION}</p>
              <button type="button" className="danger" onClick={() => void reset()}>
                Reset to defaults
              </button>
              <button type="button" className="quiet" autoFocus onClick={() => setConfirmReset(false)}>
                Keep my values
              </button>
            </div>
          )}
        </div>
      </details>
      {note &&
        (!note.scope ||
          note.scope === "general" ||
          (note.scope === "draft" && !(draftProgress || paused || draftOffer))) && (
          <p className={noteClass} role="status">
            {note.text}
          </p>
        )}
      <ModelLibrary
        focus={focus}
        onChanged={() => setLibraryChanges((n) => n + 1)}
      />
    </section>
  );
}
