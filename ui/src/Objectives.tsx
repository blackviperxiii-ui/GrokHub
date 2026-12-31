import { useEffect, useMemo, useRef, useState } from "react";
import { getMission, setMissionDone, type MissionPage, type StepStatus } from "./api";
import { CardSkeleton, Goals, TRY_AGAIN } from "./Goals";
import { NO_STEPS, Weeks, XpBar } from "./xp";
import { PageShell } from "./LayoutPrimitives";
import { StatusLine, useNote } from "./ui";
import { mergeMissionWithPlan, usePlanSnapshot } from "./features/todos/planStore";
import "./features/workboard/Workboard.css";

/** The tag at the end of a step's row, as the cabin's Objectives writes it. */
export const STEP_TAGS: Record<StepStatus, string> = {
  verified: "DONE",
  attempted: "IN PROGRESS",
  unverified: "CHECK",
  planned: "",
  cancelled: "",
};

const STATUS: Record<string, string> = {
  active: "In progress",
  needs_approval: "Waiting on you",
  paused: "Paused",
  blocked: "Needs a look",
  done: "Done",
};

export const ACCEPT_HELP = "Accept as done marks the finished steps checked and counts the task for XP.";

/** `WEDNESDAY · OCT 28`, the cabin's caption over the title. */
export function dayCaption(now: Date = new Date()): string {
  const day = now.toLocaleDateString("en-US", { weekday: "long" }).toUpperCase();
  const month = now.toLocaleDateString("en-US", { month: "short" }).toUpperCase();
  return `${day} · ${month} ${now.getDate()}`;
}

/** Objectives: the open chat's checklist with level, XP and weeks in a
 * row, the cabin's Objectives page. The steps are the chat's own to-dos;
 * on the desktop, Accept as done (and Undo) writes the cabin's outcome log. */
export function Objectives({
  conversationId,
  remote,
  onOpenChat,
  onHome,
  onAsk,
}: {
  conversationId?: string;
  remote: boolean;
  onOpenChat: (id: string) => void;
  onHome: () => void;
  /** Puts a goal follow-up's ask in the chat box. */
  onAsk?: (text: string) => void;
}) {
  const [page, setPage] = useState<MissionPage | null>(null);
  const [prevChat, setPrevChat] = useState(conversationId);
  if (prevChat !== conversationId) {
    setPrevChat(conversationId);
    setPage(null);
  }
  const planSnapshot = usePlanSnapshot(conversationId);
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const seqRef = useRef(0);

  useEffect(() => {
    const seq = ++seqRef.current;
    getMission(conversationId).then(
      (next) => {
        if (seq === seqRef.current) setPage(next);
      },
      (err) => {
        if (seq === seqRef.current) fail(err);
      },
    );
    return () => {
      seqRef.current += 1;
    };
  }, [conversationId, fail]);

  function retry() {
    clear();
    const seq = ++seqRef.current;
    getMission(conversationId).then(
      (next) => {
        if (seq === seqRef.current) setPage(next);
      },
      (err) => {
        if (seq === seqRef.current) fail(err);
      },
    );
  }

  async function toggle(done: boolean) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const next = await setMissionDone(done, conversationId);
      if (seq !== seqRef.current) return;
      setPage(next);
      ok(done ? "Accepted. The steps count as done." : "Undone. The task no longer counts.");
    } catch (err) {
      if (seq === seqRef.current) fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const mission = useMemo(
    () => mergeMissionWithPlan(page?.mission ?? null, planSnapshot, conversationId),
    [page, planSnapshot, conversationId],
  );
  const steps = mission?.steps.filter((s) => s.status !== "cancelled") ?? [];
  const hasLivePlan = Boolean(planSnapshot && !planSnapshot.dismissed && planSnapshot.conversationId === conversationId);
  const current = steps.findIndex((s) =>
    hasLivePlan ? s.status !== "verified" && s.status !== "unverified" : s.status !== "verified",
  );
  const canAccept = !remote && Boolean(mission?.canAccept);

  return (
    <PageShell className="objectives" aria-label="Objectives">
      <div className="objectives-head">
        <div>
          <p className="home-caption">{dayCaption()}</p>
          <h2>Objectives</h2>
        </div>
        {page && <XpBar xp={page.xp} full />}
      </div>
      <StatusLine note={note} />
      {page === null && note?.error && (
        <div className="card-buttons">
          <button type="button" className="quiet" onClick={retry}>
            {TRY_AGAIN}
          </button>
        </div>
      )}
      <Goals
        onAsk={onAsk}
        onChange={() => {
          const seq = ++seqRef.current;
          getMission(conversationId).then(
            (next) => {
              if (seq === seqRef.current) setPage(next);
            },
            (err) => {
              if (seq === seqRef.current) fail(err);
            },
          );
        }}
      >
        {page === null && !note && !hasLivePlan && <CardSkeleton label="Loading objectives…" />}
        {(page || hasLivePlan) && (
          <div className="card objectives-card">
            <div className="xp-line">
              <span className="xp-level">Today's objectives</span>
              {mission && mission.total > 0 && (
                <span className="xp-amount">
                  {mission.done} / {mission.total}
                </span>
              )}
            </div>
            {mission && steps.length > 0 ? (
              <>
                <p className="home-muted">
                  {mission.title && (
                    <>
                      <strong>{mission.title}</strong>
                      {" · "}
                    </>
                  )}
                  {STATUS[mission.status] ?? mission.status}
                </p>
                <ol className="objectives-steps" aria-label="Steps">
                  {steps.map((s, i) => {
                    const tag = hasLivePlan && s.status === "unverified" ? "DONE" : STEP_TAGS[s.status];
                    return (
                      <li key={s.id} className={`${s.status}${i === current ? " current" : ""}`}>
                        <span className="objectives-text">{s.text}</span>
                        {tag && <span className="objectives-tag">{tag}</span>}
                      </li>
                    );
                  })}
                </ol>
                <div className="card-buttons">
                  <button
                    type="button"
                    className={canAccept ? "quiet" : "wb-card-primary"}
                    onClick={() => onOpenChat(mission.conversationId)}
                  >
                    Open the chat
                  </button>
                  {canAccept && (
                    <button
                      type="button"
                      className="wb-primary-btn"
                      disabled={busy}
                      title={ACCEPT_HELP}
                      onClick={() => void toggle(true)}
                    >
                      Accept as done
                    </button>
                  )}
                  {!remote && mission.accepted && (
                    <button type="button" className="quiet" disabled={busy} onClick={() => void toggle(false)}>
                      Undo
                    </button>
                  )}
                </div>
              </>
            ) : (
              <p className="home-muted">{NO_STEPS}</p>
            )}
            {page && (
              <div className="objectives-streak-foot">
                <Weeks week={page.xp.week} />
                {page.xp.today > 0 && <p className="home-muted">+{page.xp.today.toLocaleString("en-US")} XP today</p>}
              </div>
            )}
          </div>
        )}
      </Goals>
      <button type="button" className="quiet objectives-back" onClick={onHome}>
        Back to Home
      </button>
    </PageShell>
  );
}
