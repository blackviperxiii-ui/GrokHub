// First run v2: after Auto Setup and Get to know you. Connect
// suggested apps (MCP Connectors), skills, local-model offer, IDE import,
// first task, and a short tour.
import { useCallback, useEffect, useRef, useState } from "react";
import "./features/settings/Settings.css";
import {
  addCatalogConnector,
  connectorCatalog,
  getLocalAi,
  getSkills,
  setSkillOn,
  signInConnector,
  type CatalogRow,
  type LocalAiView,
  type SkillRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { startPoll } from "./features/poll/startPoll";
import { keyLabel } from "./features/rail/keyLabel";
import {
  finishFirstRunV2,
  FIRST_RUN_V2_EVENT,
  FIRST_RUN_V2_LABELS,
  FIRST_RUN_V2_ORDER,
  FIRST_TASKS,
  loadFirstRunV2,
  nextStep,
  prevStep,
  reopenFirstRunV2,
  saveFirstRunV2,
  SUGGESTED_APPS,
  type FirstRunV2Progress,
  type FirstRunV2Step,
} from "./firstRunV2Api";
import { OPEN_EVENT, onboard, type ImportSource } from "./onboardApi";
import { StepTracker } from "./Progress";
import { useModalFocus } from "./ui";

export const TITLE = `Finish setting up ${PRODUCT_NAME}`;
const TRACK_STEPS = FIRST_RUN_V2_ORDER.filter((id) => id !== "done").map((id) => ({
  id,
  label: FIRST_RUN_V2_LABELS[id],
}));

/** Suggested skills to offer: cabin skills that help a first day. */
const SKILL_HINTS = ["how", "viper-mode", "tdd", "verify-this", "land-it", "qa-walkthrough"];

/** The one line under a step. "load" means the step's list never arrived, so it offers Try again. */
type Notice = { kind: "load" | "error" | "status"; text: string };

export function FirstRunV2({
  after,
  auto = true,
  onAsk,
  onOpenLocalAi,
}: {
  /** True once Auto Setup's first-run window is closed. */
  after: boolean;
  /** False: never opens by itself; only Settings opens it. */
  auto?: boolean;
  /** Send a first chat message (opens Chat). */
  onAsk: (text: string) => void;
  /** Open Settings → Local AI directly from the Local model step. */
  onOpenLocalAi?: () => void;
}) {
  const [progress, setProgress] = useState<FirstRunV2Progress>(() => loadFirstRunV2());
  const [onboardPending, setOnboardPending] = useState(true);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [apps, setApps] = useState<CatalogRow[] | null>(null);
  const [pickedApps, setPickedApps] = useState<Set<string>>(() => new Set());
  const [skills, setSkills] = useState<SkillRow[] | null>(null);
  const [pickedSkills, setPickedSkills] = useState<Set<string>>(() => new Set());
  const [local, setLocal] = useState<LocalAiView | null>(null);
  const [sources, setSources] = useState<ImportSource[] | null>(null);
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  /** Goes up with each action and each step change, so a late answer can tell it is stale. */
  const turn = useRef(0);

  const shown =
    after && !onboardPending && progress.stage === "pending" && progress.step !== "done";

  const takeProgress = useCallback((next: FirstRunV2Progress) => {
    turn.current += 1;
    setBusy(false);
    setNotice(null);
    setProgress(next);
    saveFirstRunV2(next);
  }, []);

  // Wait until Get to know you is no longer pending.
  useEffect(() => {
    if (!after || !auto) return;
    let live = true;
    onboard({ act: "view" }).then(
      (reply) => {
        if (!live) return;
        setOnboardPending(reply?.pending === true);
        if (reply?.importSources) setSources(reply.importSources);
      },
      () => {
        if (live) setOnboardPending(false);
      },
    );
    return () => {
      live = false;
    };
  }, [after, auto]);

  useEffect(() => {
    const onOpen = (e: Event) => {
      const detail = (e as CustomEvent<{ firstRunV2?: boolean; import?: boolean } | undefined>)
        .detail;
      if (detail?.firstRunV2) {
        setOnboardPending(false);
        takeProgress(reopenFirstRunV2());
        // Already on this step with a failed load: the notice is gone, so load again.
        setAttempt((n) => n + 1);
      }
    };
    const onProgress = (e: Event) => {
      const detail = (e as CustomEvent<FirstRunV2Progress>).detail;
      if (detail) setProgress(detail);
    };
    window.addEventListener(OPEN_EVENT, onOpen);
    window.addEventListener(FIRST_RUN_V2_EVENT, onProgress);
    return () => {
      window.removeEventListener(OPEN_EVENT, onOpen);
      window.removeEventListener(FIRST_RUN_V2_EVENT, onProgress);
    };
  }, [takeProgress]);

  // When Get to know you closes (skip/save), re-check so this wizard can open.
  useEffect(() => {
    if (!after || !auto || !onboardPending) return;
    return startPoll(() => {
      onboard({ act: "view" }).then(
        (reply) => {
          setOnboardPending(reply?.pending === true);
          if (reply?.importSources) setSources(reply.importSources);
        },
        () => setOnboardPending(false),
      );
    }, { intervalMs: 800 });
  }, [after, auto, onboardPending]);

  useEffect(() => {
    if (shown) box.current?.focus();
  }, [shown, progress.step]);
  useModalFocus(box, shown, undefined, () => takeProgress(finishFirstRunV2(true)));

  // Load step data when that step is current.
  useEffect(() => {
    if (!shown) return;
    let alive = true;
    const failed = (err: unknown) => {
      if (alive) setNotice({ kind: "load", text: errorText(err) });
    };
    const step = progress.step;
    if (step === "apps" && apps === null) {
      connectorCatalog(false).then(
        (view) => {
          if (!alive) return;
          const wanted = new Set(SUGGESTED_APPS.map((a) => a.id));
          setApps(view.rows.filter((r) => wanted.has(r.id)).slice(0, 8));
        },
        failed,
      );
    }
    if (step === "skills" && skills === null) {
      getSkills().then(
        (page) => {
          if (!alive) return;
          const ranked = [...page.rows].sort((a, b) => {
            const ai = SKILL_HINTS.indexOf(a.name);
            const bi = SKILL_HINTS.indexOf(b.name);
            return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi);
          });
          setSkills(ranked.slice(0, 8));
          setPickedSkills(new Set(ranked.filter((s) => s.on).map((s) => s.name).slice(0, 8)));
        },
        failed,
      );
    }
    if (step === "local" && local === null) {
      getLocalAi().then((view) => {
        if (alive) setLocal(view);
      }, failed);
    }
    if (step === "import" && sources === null) {
      onboard({ act: "view" }).then(
        (reply) => {
          if (alive) setSources(reply?.importSources ?? []);
        },
        failed,
      );
    }
    return () => {
      alive = false;
    };
  }, [shown, progress.step, apps, skills, local, sources, attempt]);

  if (!shown) return null;

  const step = progress.step;
  const go = (to: FirstRunV2Step) => takeProgress({ stage: "pending", step: to });
  const skipAll = () => {
    takeProgress(finishFirstRunV2(true));
  };
  const finish = () => {
    takeProgress(finishFirstRunV2(false));
  };
  const loadFailed = notice?.kind === "load";
  const retryLoad = () => {
    setNotice(null);
    setAttempt((n) => n + 1);
    // The button leaves with the notice; keep the keyboard inside the window.
    box.current?.focus();
  };
  const back = prevStep(step);
  const forward = nextStep(step);

  let title = TITLE;
  let body;
  switch (step) {
    case "apps":
      title = "Connect apps";
      body = (
        <>
          <p>Pick up to 8. Each uses the MCPs &amp; Connectors flow. Skip any you do not need.</p>
          {apps === null && !loadFailed && <p className="note">Loading catalog…</p>}
          <ul className="first-run-list" aria-label="Suggested apps">
            {(apps ?? []).map((row) => {
              const why = SUGGESTED_APPS.find((a) => a.id === row.id)?.why ?? row.description;
              const on = pickedApps.has(row.id) || row.installed;
              return (
                <li key={row.id}>
                  <span>
                    <strong>{row.name}</strong>
                    <span className="note">{why}</span>
                  </span>
                  <button
                    type="button"
                    className="chip"
                    disabled={busy || row.installed}
                    aria-pressed={on}
                    onClick={() => void toggleApp(row)}
                  >
                    {row.installed ? "Connected" : on ? "Selected" : "Add"}
                  </button>
                </li>
              );
            })}
          </ul>
        </>
      );
      break;
    case "skills":
      title = "Pick skills";
      body = (
        <>
          <p>Turn on skills you want chat to use. You can change them later on the Skills page.</p>
          {skills === null && !loadFailed && <p className="note">Loading skills…</p>}
          <ul className="first-run-list" aria-label="Skills">
            {(skills ?? []).map((row) => {
              const on = pickedSkills.has(row.name);
              return (
                <li key={row.name}>
                  <span>
                    <strong>{row.name}</strong>
                    <span className="note">{row.description || row.trigger}</span>
                  </span>
                  <button
                    type="button"
                    className="chip"
                    disabled={busy}
                    aria-pressed={on}
                    onClick={() => void toggleSkill(row, !on)}
                  >
                    {on ? "On" : "Off"}
                  </button>
                </li>
              );
            })}
          </ul>
        </>
      );
      break;
    case "local":
      title = "Local model";
      body = loadFailed ? null : (
        <LocalOffer
          view={local}
          busy={busy}
          onOpenLocalAi={
            onOpenLocalAi
              ? () => {
                  skipAll();
                  onOpenLocalAi();
                }
              : undefined
          }
        />
      );
      break;
    case "import":
      title = "Import notes";
      body = (
        <>
          <p>
            Pull notes from OpenClaw, Hermes, Claude Code, Cursor or Codex when they are on this
            computer. Add notes saves the merged drafts into USER.md, SOUL.md and MEMORY.md.
          </p>
          {sources === null && !loadFailed && <p className="note">Looking for notes…</p>}
          {sources?.length === 0 && (
            <p className="note">No importable workspace found on this computer.</p>
          )}
          {sources && sources.length > 0 && (
            <ul className="first-run-list" aria-label="Import sources">
              {sources.map((s) => (
                <li key={s.id}>
                  <span>
                    <strong>{s.label}</strong>
                    <span className="note">Found on this computer</span>
                  </span>
                  <button
                    type="button"
                    className="chip"
                    disabled={busy}
                    onClick={() => void importSource(s)}
                  >
                    Add notes
                  </button>
                </li>
              ))}
            </ul>
          )}
        </>
      );
      break;
    case "task":
      title = "Your first task";
      body = (
        <>
          <p>Pick one. Chat opens and sends it so you get an answer without opening Settings.</p>
          <div className="first-run-choices" role="group" aria-label="First task">
            {FIRST_TASKS.map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => {
                  finish();
                  onAsk(t.prompt);
                }}
              >
                {t.label}
              </button>
            ))}
          </div>
        </>
      );
      break;
    case "tour":
      title = "Quick tour";
      body = (
        <>
          <p>
            The left rail opens Home, Chat, Pulse and more. Press {keyLabel("Ctrl+K")} for the
            palette. Connectors and Skills sit under Make.
          </p>
          <p className="note">Next, pick a first task — or skip and explore on your own.</p>
        </>
      );
      break;
    case "done":
      title = "You're ready";
      body = <p>Open Chat whenever you like. Re-run setup from Settings → Personal.</p>;
      break;
  }

  /** Run one action with the buttons off, then show what it returns. Leaving the
   * step retires it: `live` turns false and its answer is dropped. */
  async function runAction(work: (live: () => boolean) => Promise<Notice | null>) {
    turn.current += 1;
    const mine = turn.current;
    const live = () => turn.current === mine;
    setBusy(true);
    setNotice(null);
    let result: Notice | null;
    try {
      result = await work(live);
    } catch (err) {
      result = { kind: "error", text: errorText(err) };
    }
    if (!live()) return;
    setBusy(false);
    setNotice(result);
  }

  async function toggleApp(row: CatalogRow) {
    if (row.installed || pickedApps.has(row.id)) {
      setPickedApps((set) => {
        const next = new Set(set);
        next.delete(row.id);
        return next;
      });
      return;
    }
    if (pickedApps.size >= 8) {
      setNotice({ kind: "error", text: "You can connect up to 8 suggested apps here." });
      return;
    }
    await runAction(async (live) => {
      const changed = await addCatalogConnector(row.id);
      if (row.auth === "oauth" || row.auth === "google") {
        if (!live()) return null;
        // The sign-in waits for the browser for up to five minutes: say so, and name the way out.
        setNotice({
          kind: "status",
          text: `Finish signing in to ${row.name} in your browser, or press Esc to skip setup.`,
        });
        const signed = await signInConnector(row.id);
        const mine = signed.rows.find((c) => c.name === row.id);
        if (mine?.status === "error") {
          return { kind: "error", text: errorText(mine.error || signed.status) };
        }
      }
      // Only now: a failed sign-in keeps its Add button, and adding twice is safe.
      setPickedApps((set) => new Set(set).add(row.id));
      setApps((list) =>
        list?.map((r) =>
          r.id === row.id ? { ...r, installed: changed.rows.some((c) => c.name === row.id) } : r,
        ) ?? list,
      );
      return null;
    });
  }

  async function toggleSkill(row: SkillRow, on: boolean) {
    await runAction(async () => {
      await setSkillOn(row.name, on);
      setPickedSkills((set) => {
        const next = new Set(set);
        if (on) next.add(row.name);
        else next.delete(row.name);
        return next;
      });
      return null;
    });
  }

  async function importSource(source: ImportSource) {
    await runAction(async () => {
      const draft = await onboard({
        act: "draft",
        answers: {
          name: "",
          callMe: "",
          about: "",
          tone: "",
          soulNotes: "",
          goals: "",
          interests: "",
          routines: "",
          apps: "",
          prefs: "",
          remember: "",
        },
      });
      if (!draft?.drafts) return { kind: "error", text: "Could not draft notes for import." };
      const next = await onboard({
        act: "openclaw",
        drafts: draft.drafts,
        source: source.id,
      });
      if (!next?.drafts) {
        return { kind: "error", text: next?.note ?? "Could not import notes." };
      }
      const saved = await onboard({ act: "save", drafts: next.drafts });
      if (!saved?.saved) {
        return {
          kind: "error",
          text: saved?.note ?? next.note ?? "Could not save imported notes.",
        };
      }
      const note = next.note || saved.note;
      if (note) return { kind: "error", text: note };
      return { kind: "status", text: `Saved notes from ${source.label}.` };
    });
  }

  return (
    <div className="first-run-backdrop">
      <div
        ref={box}
        tabIndex={-1}
        className="card first-run onboard first-run-v2"
        role="dialog"
        aria-modal="true"
        aria-labelledby="first-run-v2-title"
        onKeyDown={(e) => {
          if (e.key === "Escape") skipAll();
        }}
      >
        <h2 id="first-run-v2-title">{title}</h2>
        <StepTracker steps={TRACK_STEPS} current={step} label="First-run steps" />
        {body}
        {notice && (
          <p
            className={notice.kind === "status" ? "note" : "note warn"}
            role={notice.kind === "status" ? "status" : "alert"}
          >
            {notice.text}
            {loadFailed && (
              <>
                {" "}
                <button type="button" className="quiet" onClick={retryLoad}>
                  Try again
                </button>
              </>
            )}
          </p>
        )}
        <div className="first-run-foot">
          <button type="button" className="chip first-run-skip" disabled={busy} onClick={skipAll}>
            Skip setup
          </button>
          {back && (
            <button type="button" className="chip" disabled={busy} onClick={() => go(back)}>
              Back
            </button>
          )}
          {step !== "task" && step !== "done" && (
            <button type="button" className="cta" disabled={busy} onClick={() => go(forward)}>
              Next
            </button>
          )}
          {step === "task" && (
            <button type="button" className="chip" disabled={busy} onClick={finish}>
              Skip task
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function LocalOffer({
  view,
  busy = false,
  onOpenLocalAi,
}: {
  view: LocalAiView | null;
  busy?: boolean;
  onOpenLocalAi?: () => void;
}) {
  if (view === null) return <p className="note">Checking this PC…</p>;
  const can =
    view.picker.models.some((m) => m.bucket === "fast" || m.bucket === "ok" || m.bucket === "slow") ||
    view.engine.state === "ready" ||
    view.engine.state === "missing" ||
    view.status.state !== "Not set up";
  if (!can) {
    return (
      <p>
        This PC does not look ready for an on-device model yet. You can set one up later in Settings
        → Local AI.
      </p>
    );
  }
  return (
    <>
      <p>
        This PC can run a local model. Open Settings → Local AI when you want one — or skip and keep
        using Grok.
      </p>
      <p className="note">
        Status: {view.status.state}
        {view.status.model ? ` · ${view.status.model}` : ""}. Engine: {view.engine.state}.
      </p>
      {onOpenLocalAi && (
        <div className="card-buttons">
          <button type="button" className="chip" disabled={busy} onClick={onOpenLocalAi}>
            Open Local AI
          </button>
        </div>
      )}
    </>
  );
}
