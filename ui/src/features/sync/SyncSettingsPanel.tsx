import { useEffect, useRef, useState } from "react";
import { PRODUCT_NAME } from "../../brand";
import { Toggle } from "../../Toggle";
import {
  ATTACHMENT_MAX_MB_STEPS,
  NEVER_SYNCED_LIST,
  getSyncSettings,
  setSyncAttachmentMaxMb,
  setSyncAutoDownloadAttachments,
  setSyncCategory,
  type SyncCategoryKey,
  type SyncSettings,
} from "./syncApi";
import "./Sync.css";
import "./SyncSettingsPanel.css";

interface CategoryMeta {
  key: SyncCategoryKey;
  label: string;
  description: string;
  defaultOff?: boolean;
}

export const SYNC_CATEGORIES: CategoryMeta[] = [
  {
    key: "chats",
    label: "Chats",
    description: "Your chats (Main and chats you keep private stay on this computer)",
  },
  {
    key: "attachments",
    label: "Attachments",
    description: "Files added to synced chats, up to the size set below",
  },
  {
    key: "memory",
    label: "Memory",
    description: `What ${PRODUCT_NAME} remembers about you`,
  },
  {
    key: "skills",
    label: "Skills",
    description: "Skills from you and the app that can be used on your paired devices",
  },
  {
    key: "preferences",
    label: "Preferences",
    description: "Look and behavior settings",
  },
  {
    key: "workboard",
    label: "Workboard & tasks",
    description: "Your tasks and their progress",
  },
  {
    key: "notifications",
    label: "Notifications",
    description: "Alerts and which ones you've read, on all your devices",
  },
  {
    key: "printLab",
    label: "Print Lab",
    description: "Your filament spools (printer connections stay on this computer)",
  },
  {
    key: "learning",
    label: "Learning",
    description: `What ${PRODUCT_NAME} learns from your feedback`,
    defaultOff: true,
  },
  {
    key: "routines",
    label: "Routines",
    description: "See routines and automations from your other devices (each runs only on its own device)",
    defaultOff: true,
  },
  {
    key: "savedLocations",
    label: "Saved Locations",
    description: "Places you've saved",
    defaultOff: true,
  },
];

export const CATEGORY_OFF_HELPER =
  "Syncing is off for this category. Existing copies on other devices remain until you turn it back on.";

function stepIndexForMb(mb: number): number {
  let best = 0;
  let bestDist = Infinity;
  for (let i = 0; i < ATTACHMENT_MAX_MB_STEPS.length; i += 1) {
    const dist = Math.abs(ATTACHMENT_MAX_MB_STEPS[i] - mb);
    if (dist < bestDist) {
      bestDist = dist;
      best = i;
    }
  }
  return best;
}

const FALLBACK_SAVE_MS = 400;
const SLIDER_KEYS = new Set([
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

type LoadState =
  | { kind: "loading" }
  | { kind: "error" }
  | { kind: "ready"; settings: SyncSettings };

type ToggleKey = SyncCategoryKey | "autoDownload";

interface SizeView {
  /** The value the user picked and that is not saved yet. */
  draft: number | null;
  failed: boolean;
}

interface Callbacks {
  onChanged?: () => void;
  onGlobalError?: (err: unknown) => void;
}

/**
 * Owns every save of the panel. It lives outside React state so a queued
 * attachment size still saves after the panel is hidden or unmounted.
 */
function createSaver(publish: (view: SizeView) => void, apply: (patch: (s: SyncSettings) => SyncSettings) => void) {
  let callbacks: Callbacks = {};
  let visible = false;
  let hasLoaded = false;
  let writes = 0;
  let saved = 0;
  let draft: number | null = null;
  let uncommitted = false;
  let queued: number | null = null;
  let failed = false;
  let held = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let sizeRun: Promise<void> | null = null;
  const running = new Set<Promise<unknown>>();

  const show = () => publish({ draft, failed });

  function clearTimer() {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  }

  function reportHidden(err: unknown) {
    if (!visible) callbacks.onGlobalError?.(err);
  }

  function track<T>(work: Promise<T>): Promise<T> {
    const done = work.then(
      () => undefined,
      () => undefined,
    );
    writes += 1;
    running.add(done);
    void done.then(() => running.delete(done));
    return work;
  }

  async function runSizes() {
    while (queued !== null) {
      const mb = queued;
      queued = null;
      if (mb === saved) continue;
      try {
        const next = await setSyncAttachmentMaxMb(mb);
        saved = next.attachmentMaxMb;
        apply((s) => ({ ...s, attachmentMaxMb: next.attachmentMaxMb }));
        callbacks.onChanged?.();
      } catch (err) {
        if (queued === null) {
          failed = true;
          reportHidden(err);
        }
      }
    }
    sizeRun = null;
    if (!failed && !uncommitted) draft = null;
    show();
  }

  function commit() {
    clearTimer();
    if (draft === null) return;
    uncommitted = false;
    failed = false;
    queued = draft;
    if (sizeRun === null) {
      if (draft === saved) {
        queued = null;
        draft = null;
      } else {
        sizeRun = track(runSizes());
      }
    }
    show();
  }

  function release() {
    held = false;
    window.removeEventListener("pointerup", release);
    window.removeEventListener("pointercancel", release);
    if (uncommitted) commit();
  }

  return {
    setCallbacks(next: Callbacks) {
      callbacks = next;
    },
    setVisible(next: boolean) {
      visible = next;
      if (!next) release();
    },
    async read(): Promise<SyncSettings> {
      for (;;) {
        while (running.size > 0) await Promise.all(running);
        const before = writes;
        const next = await getSyncSettings();
        if (before === writes) return next;
      }
    },
    loaded(settings: SyncSettings) {
      hasLoaded = true;
      saved = settings.attachmentMaxMb;
      if (failed && draft === saved) {
        failed = false;
        draft = null;
        show();
      }
    },
    reportLoadError(err: unknown) {
      if (hasLoaded) callbacks.onGlobalError?.(err);
    },
    async saveToggle(save: () => Promise<SyncSettings>, patch: (s: SyncSettings, next: SyncSettings) => SyncSettings) {
      try {
        const next = await track(save());
        apply((s) => patch(s, next));
        callbacks.onChanged?.();
        return true;
      } catch (err) {
        reportHidden(err);
        return false;
      }
    },
    change(mb: number) {
      draft = mb;
      uncommitted = true;
      failed = false;
      clearTimer();
      if (!held) timer = setTimeout(commit, FALLBACK_SAVE_MS);
      show();
    },
    holdPointer() {
      held = true;
      clearTimer();
      window.addEventListener("pointerup", release);
      window.addEventListener("pointercancel", release);
    },
    holdKey() {
      held = true;
      clearTimer();
    },
    release,
    retry: commit,
  };
}

function InlineError({ message, onRetry }: { message: string; onRetry?: () => void }) {
  return (
    <div className="sync-settings-error" role="alert">
      <span>{message}</span>
      {onRetry && (
        <button type="button" onClick={onRetry}>
          Try again
        </button>
      )}
    </div>
  );
}

/**
 * "What syncs" section: 11 category toggles (zero confirmation modals),
 * discrete attachment max-size slider (1..128 MB, default 8 MB), separate
 * auto-download toggle, and read-only "Never synced" list.
 */
export function SyncSettingsPanel({
  shown = true,
  onChanged,
  onGlobalError,
}: {
  shown?: boolean;
  onChanged?: () => void;
  onGlobalError?: (err: unknown) => void;
}) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [size, setSize] = useState<SizeView>({ draft: null, failed: false });
  const [pending, setPending] = useState<ReadonlySet<ToggleKey>>(new Set());
  const [failedToggles, setFailedToggles] = useState<ReadonlySet<ToggleKey>>(new Set());
  const panelRef = useRef<HTMLDivElement>(null);
  const sliderRef = useRef<HTMLInputElement>(null);
  const [saver] = useState(() =>
    createSaver(setSize, (patch) =>
      setLoad((now) => (now.kind === "ready" ? { kind: "ready", settings: patch(now.settings) } : now)),
    ),
  );

  useEffect(() => {
    saver.setCallbacks({ onChanged, onGlobalError });
  }, [saver, onChanged, onGlobalError]);

  useEffect(() => {
    if (!shown) return;
    saver.setVisible(true);
    return () => saver.setVisible(false);
  }, [saver, shown]);

  useEffect(() => {
    if (!shown) return;
    let stale = false;
    const fail = (err: unknown) => {
      if (stale) return;
      setLoad((now) => (now.kind === "ready" ? now : { kind: "error" }));
      saver.reportLoadError(err);
    };
    saver.read().then((next) => {
      if (stale) return;
      if (!next) {
        fail(new Error("Couldn't load sync settings."));
        return;
      }
      saver.loaded(next);
      setLoad({ kind: "ready", settings: next });
    }, fail);
    return () => {
      stale = true;
      setLoad((now) => (now.kind === "error" ? { kind: "loading" } : now));
    };
  }, [saver, shown, attempt]);

  async function saveToggle(
    key: ToggleKey,
    save: () => Promise<SyncSettings>,
    patch: (s: SyncSettings, next: SyncSettings) => SyncSettings,
  ) {
    const without = (keys: ReadonlySet<ToggleKey>) => new Set([...keys].filter((k) => k !== key));
    setPending((keys) => new Set(keys).add(key));
    setFailedToggles(without);
    const ok = await saver.saveToggle(save, patch);
    setPending(without);
    if (!ok) setFailedToggles((keys) => new Set(keys).add(key));
  }

  if (load.kind !== "ready" && !shown) return null;

  function renderReady(settings: SyncSettings) {
    const mb = size.draft ?? settings.attachmentMaxMb;
    return (
      <>
        <div className="sync-category-grid" role="group" aria-label="Sync categories">
          {SYNC_CATEGORIES.map((cat) => {
            const enabled = settings.categories[cat.key];
            return (
              <div key={cat.key} className="sync-category-card">
                <Toggle
                  checked={enabled}
                  disabled={pending.has(cat.key)}
                  ariaLabel={`Sync ${cat.label}`}
                  onChange={(on) =>
                    void saveToggle(
                      cat.key,
                      () => setSyncCategory(cat.key, on),
                      (s, next) => ({ ...s, categories: { ...s.categories, [cat.key]: next.categories[cat.key] } }),
                    )
                  }
                >
                  {cat.label}
                </Toggle>
                <p className="sync-category-help">{cat.description}</p>
                {!enabled && <p className="sync-category-help">{CATEGORY_OFF_HELPER}</p>}
                {failedToggles.has(cat.key) && <InlineError message={`Couldn't save ${cat.label}.`} />}
              </div>
            );
          })}
        </div>

        <div className="sync-attachment-card" role="group" aria-label="Attachment sync limits">
          <div className="sync-slider-head">
            <label htmlFor="sync-attachment-max-slider">Maximum attachment size per file</label>
            <span className="sync-slider-value" data-testid="attachment-max-value">
              {mb} MB
            </span>
          </div>
          <input
            ref={sliderRef}
            id="sync-attachment-max-slider"
            type="range"
            className="sync-slider"
            min={0}
            max={ATTACHMENT_MAX_MB_STEPS.length - 1}
            step={1}
            value={stepIndexForMb(mb)}
            aria-label="Maximum attachment size"
            aria-valuetext={`${mb} MB`}
            onChange={(e) => saver.change(ATTACHMENT_MAX_MB_STEPS[Number(e.target.value)] ?? 8)}
            onPointerDown={() => saver.holdPointer()}
            onPointerUp={() => saver.release()}
            onPointerCancel={() => saver.release()}
            onKeyDown={(e) => {
              if (SLIDER_KEYS.has(e.key)) saver.holdKey();
            }}
            onKeyUp={() => saver.release()}
            onBlur={() => saver.release()}
          />
          <div className="sync-slider-ticks" aria-hidden="true">
            {ATTACHMENT_MAX_MB_STEPS.map((step) => (
              <span key={step}>{step}</span>
            ))}
          </div>
          {size.failed && (
            <InlineError
              message="Couldn't save the attachment size."
              onRetry={() => {
                sliderRef.current?.focus({ preventScroll: true });
                saver.retry();
              }}
            />
          )}
          <Toggle
            checked={settings.autoDownloadAttachments}
            disabled={pending.has("autoDownload")}
            ariaLabel="Download attachments automatically"
            onChange={(on) =>
              void saveToggle(
                "autoDownload",
                () => setSyncAutoDownloadAttachments(on),
                (s, next) => ({ ...s, autoDownloadAttachments: next.autoDownloadAttachments }),
              )
            }
          >
            Download attachments automatically
          </Toggle>
          {failedToggles.has("autoDownload") && <InlineError message="Couldn't save automatic downloads." />}
        </div>

        <div role="group" aria-label="Never synced">
          <h3>Never synced</h3>
          <ul className="sync-never-list">
            {NEVER_SYNCED_LIST.map((item) => (
              <li key={item.id} className="sync-never-item">
                <span className="sync-never-label">{item.label}</span>
                <span className="sync-never-reason">{item.reason}</span>
              </li>
            ))}
          </ul>
        </div>
      </>
    );
  }

  return (
    <div ref={panelRef} className="sync-settings-panel" role="region" aria-label="What syncs" tabIndex={-1}>
      {load.kind === "loading" && (
        <p className="sync-settings-loading" role="status">
          Loading sync settings…
        </p>
      )}
      {load.kind === "error" && (
        <InlineError
          message="Couldn't load sync settings."
          onRetry={() => {
            panelRef.current?.focus({ preventScroll: true });
            setLoad({ kind: "loading" });
            setAttempt((n) => n + 1);
          }}
        />
      )}
      {load.kind === "ready" && renderReady(load.settings)}
    </div>
  );
}
