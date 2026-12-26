import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  clearAgentTasks,
  getAgentTasks,
  getTeam,
  pairedComputers,
  removeAgent,
  removeTeam,
  saveAgent,
  saveTeam,
  type AgentAccess,
  type AgentKind,
  type AgentProfile,
  type AgentTask,
  type AgentTaskState,
  type AgentTeam,
  type PairedComputer,
  type TeamPage,
} from "./teamApi";
import { ago } from "./Devices";
import { errorText } from "./errorText";
import { startPoll } from "./features/poll/startPoll";
import { NO_MATCHING_TASKS, TASK_OUTCOMES, TaskLogFilter, useTaskFilter, type TaskOutcome } from "./features/team/taskLogFilter";
import { PageShell } from "./LayoutPrimitives";
import { ConfirmRow, PageHead, StatusLine, useNote } from "./ui";
import "./features/team/Team.css";

export const KINDS: { kind: AgentKind; label: string; hint: string }[] = [
  { kind: "role", label: "Role", hint: "A job to hand off, like research or writing." },
  { kind: "family", label: "Family", hint: "Someone at home, with their own chats and memory." },
  { kind: "staff", label: "Staff", hint: "Someone who works with you." },
  {
    kind: "customer",
    label: "Customer",
    hint: "Answers questions, read only. It never starts a message.",
  },
];

export const ACCESS_LABELS: Record<AgentAccess, string> = {
  read_only: "Read only",
  auto: "Auto",
};

export const STATE_LABELS: Record<AgentTaskState, string> = {
  TASK_STATE_SUBMITTED: "Sent",
  TASK_STATE_WORKING: "Working",
  TASK_STATE_INPUT_REQUIRED: "Needs an answer",
  TASK_STATE_AUTH_REQUIRED: "Needs a sign-in",
  TASK_STATE_COMPLETED: "Answered",
  TASK_STATE_FAILED: "Failed",
  TASK_STATE_CANCELED: "Stopped",
  TASK_STATE_REJECTED: "Refused",
};

export const TEAM_LEDE = "Agents you set up, and what they were asked.";
export const TEAM_RULE =
  "The lead and each member on a team may message each other. Members reach one another only through Talks to.";
export const LEADS_TEAM = "It leads this team. Edit the team to hand the lead to someone else.";
export const LOAD_FAILED_RETRY = "Try again";
export const AGENTS_EMPTY = "No agents yet. Make one from a kind above.";
export const TASKS_EMPTY =
  "No messages yet. When you or one of your agents asks an agent something, it shows here.";
export const KEPT_FOLDER =
  "Its chats and memory stay in its folder and come back if you make an agent with the same name.";
export const SHARE_LEGEND = "Paired computers that can message it";
export const NO_COMPUTERS = "No computer is paired yet. Pair one in Devices, under Share.";
export const OPEN_DEVICES = "Open Devices";
export const GONE_COMPUTER = "A computer that's no longer paired";
export const SHARE_PAUSED = "Sharing is paused, so no computer can message it until you tick one.";
export const DISCARD_QUESTION = "Discard unsaved changes?";

const POLL_MS = 5000;
const kindLabel = (kind: AgentKind) => KINDS.find((k) => k.kind === kind)?.label ?? kind;

/** The paired computers that may message the agent now. */
const sharedWith = (a: AgentProfile) => (a.share ? (a.share_with ?? []) : []);

/** Shared, with computers listed, but switched off in the file. */
const paused = (a: AgentProfile) => !a.share && (a.share_with?.length ?? 0) > 0;

function sharedLabel(a: AgentProfile): string {
  const n = sharedWith(a).length;
  if (paused(a)) return "sharing paused";
  return n === 0 ? "" : `shared with ${n} computer${n === 1 ? "" : "s"}`;
}

/** The end of a device id, to tell two rows apart. */
const idTail = (id: string) => (id.length > 6 ? `…${id.slice(-6)}` : id);

/** A paired computer's row: its name, when it last called, and the end of
 * its id when another paired computer has the same name. */
function computerLabel(c: PairedComputer, all: PairedComputer[], now: number): string {
  const seen = c.lastSeen > 0 ? `Last used ${ago(c.lastSeen, now)}` : "Paired, not used yet";
  const twin = all.some((o) => o.id !== c.id && o.name === c.name);
  return `${c.name} · ${seen}${twin ? ` · ${idTail(c.id)}` : ""}`;
}

/** The agent's name, with its id only when the name could also mean another
 * agent: its name in any case, or its id (a renamed agent keeps the old one).
 * A removed agent is left with its id. */
function distinctName(id: string, all: AgentProfile[]): string {
  const a = all.find((o) => o.id === id);
  if (!a) return id;
  const name = a.name.toLowerCase();
  const twin = all.some((o) => o.id !== id && (o.name.toLowerCase() === name || o.id === name));
  return twin ? `${a.name} (${id})` : a.name;
}

/** A file id from a name: lowercase letters, digits and dashes, at most 40
 * long, made unique against `taken`. */
export function idFor(name: string, taken: string[]): string {
  const base =
    name
      .normalize("NFKD")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+/, "")
      .slice(0, 36)
      .replace(/-+$/, "") || "agent";
  let id = base;
  for (let n = 2; taken.includes(id); n++) id = `${base}-${n}`;
  return id;
}

/** What removing the agent does besides keeping its folder. */
function removeDetail(a: AgentProfile, page: TeamPage): string {
  const led = page.teams.find((t) => t.lead === a.id);
  return led ? `${KEPT_FOLDER} It leads ${led.name}, which goes with it.` : KEPT_FOLDER;
}

function newProfile(kind: AgentKind): AgentProfile {
  return {
    id: "",
    name: "",
    kind,
    access: kind === "customer" ? "read_only" : "auto",
    about: "",
    desktop: false,
    share: false,
  };
}

type AgentDraft = { profile: AgentProfile; add: boolean };
type TeamDraft = { team: AgentTeam; add: boolean };
type Confirm = { kind: "agent" | "team"; id: string } | "log" | null;

function sameList(a?: string[], b?: string[]): boolean {
  const left = a ?? [];
  const right = b ?? [];
  return left.length === right.length && left.every((value, idx) => value === right[idx]);
}

function agentProfileChanged(a: AgentProfile, b: AgentProfile): boolean {
  return (
    a.name !== b.name ||
    a.kind !== b.kind ||
    a.access !== b.access ||
    a.about !== b.about ||
    a.desktop !== b.desktop ||
    a.share !== b.share ||
    (a.team ?? "") !== (b.team ?? "") ||
    (a.model_tier ?? "") !== (b.model_tier ?? "") ||
    !sameList(a.talks_to, b.talks_to) ||
    !sameList(a.share_with, b.share_with)
  );
}

function teamChanged(a: AgentTeam, b: AgentTeam): boolean {
  return a.name !== b.name || a.lead !== b.lead;
}

function useDiscardGuard<T>() {
  const [draft, setDraft] = useState<T | null>(null);
  const [pending, setPending] = useState<{ next: T | null } | null>(null);
  const dirtyRef = useRef(false);

  const setDirty = useCallback((dirty: boolean) => {
    dirtyRef.current = dirty;
    if (!dirty) setPending(null);
  }, []);

  const open = useCallback((next: T) => {
    if (!dirtyRef.current) {
      setPending(null);
      setDraft(next);
      return;
    }
    setPending({ next });
  }, []);

  const requestCancel = useCallback(() => {
    if (!dirtyRef.current) {
      setPending(null);
      setDraft(null);
      return;
    }
    setPending((now) => (now ? null : { next: null }));
  }, []);

  const confirmDiscard = useCallback(() => {
    dirtyRef.current = false;
    const next = pending?.next ?? null;
    setPending(null);
    setDraft(next);
  }, [pending]);

  const keepEditing = useCallback(() => setPending(null), []);

  const closeSaved = useCallback(() => {
    dirtyRef.current = false;
    setPending(null);
    setDraft(null);
  }, []);

  return {
    draft,
    askingDiscard: pending !== null,
    setDirty,
    open,
    requestCancel,
    confirmDiscard,
    keepEditing,
    closeSaved,
  };
}

const PILL_CLASSES: Record<TaskOutcome, string> = {
  running: " team-pill--warn",
  answered: " team-pill--ok",
  failed: " team-pill--error",
  stopped: "",
};

function SkeletonCard({ text }: { text: string }) {
  return (
    <div className="team-skel-grid" aria-busy="true">
      <div className="card">
        <p className="empty">{text}</p>
        <div className="team-skel" aria-hidden="true" />
        <div className="team-skel team-skel--short" aria-hidden="true" />
      </div>
    </div>
  );
}

/** The person's agents and teams, and the log of what each was asked.
 * `shown` keeps the log fresh only while the page is on screen. `onChat`
 * fills Chat's box; `onOpenDevices` is left out where there is no Devices page. */
export function Team({
  shown = true,
  onChat,
  onOpenDevices,
}: {
  shown?: boolean;
  onChat?: (text: string) => void;
  onOpenDevices?: () => void;
}) {
  const [page, setPage] = useState<TeamPage | null>(null);
  const [tasks, setTasks] = useState<AgentTask[] | null>(null);
  const agentGuard = useDiscardGuard<AgentDraft>();
  const teamGuard = useDiscardGuard<TeamDraft>();
  const agent = agentGuard.draft;
  const team = teamGuard.draft;
  const [confirm, setConfirm] = useState<Confirm>(null);
  const filter = useTaskFilter(tasks ?? []);
  const [busy, setBusy] = useState(false);
  const { note, ok, fail, clear } = useNote();
  const tasksSeq = useRef(0);
  const pollErrRef = useRef<string | null>(null);
  /** Set while a save or remove is in flight, so a second click starts nothing. */
  const running = useRef(false);
  const noteRef = useRef(note);

  useEffect(() => {
    noteRef.current = note;
  }, [note]);

  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let live = true;
    getTeam().then(
      (got) => {
        if (live) setPage(got);
      },
      (err) => {
        if (live) {
          pollErrRef.current = null;
          fail(err);
        }
      },
    );
    return () => {
      live = false;
    };
  }, [attempt, fail]);

  useEffect(() => {
    if (!shown) return;
    let live = true;
    const load = () => {
      const seq = ++tasksSeq.current;
      return getAgentTasks().then(
        (now) => {
          if (!live || seq !== tasksSeq.current) return;
          setTasks(now);
          const prevErr = pollErrRef.current;
          if (prevErr !== null) {
            pollErrRef.current = null;
            if (noteRef.current?.error && noteRef.current.text === prevErr) {
              clear();
            }
          }
        },
        (err: unknown) => {
          if (!live || seq !== tasksSeq.current) return;
          setTasks((kept) => kept ?? []);
          const msg = errorText(err);
          if (pollErrRef.current !== msg) {
            pollErrRef.current = msg;
            fail(err);
          }
        },
      );
    };
    void load();
    const stop = startPoll(() => void load(), { intervalMs: POLL_MS });
    return () => {
      live = false;
      tasksSeq.current += 1;
      stop();
    };
  }, [shown, fail, clear]);

  async function run(work: () => Promise<TeamPage>, done: string) {
    if (running.current) return false;
    running.current = true;
    setBusy(true);
    try {
      setPage(await work());
      ok(done);
      setConfirm(null);
      return true;
    } catch (err) {
      fail(err);
      return false;
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  const name = (id: string) => page?.agents.find((a) => a.id === id)?.name ?? id;
  const freeLead = page?.agents.find((a) => !page.teams.some((t) => t.lead === a.id));

  async function submitAgent(profile: AgentProfile, add: boolean) {
    const taken = page?.agents.map((a) => a.id) ?? [];
    const named = { ...profile, name: profile.name.trim() };
    const saved = add ? { ...named, id: idFor(named.name, taken) } : named;
    const done = add ? `Made ${saved.name}.` : `Saved ${saved.name}.`;
    if (await run(() => saveAgent(saved, add), done)) agentGuard.closeSaved();
  }

  async function submitTeam(draft: AgentTeam, add: boolean) {
    const taken = page?.teams.map((t) => t.id) ?? [];
    const named = { ...draft, name: draft.name.trim() };
    const saved = add ? { ...named, id: idFor(named.name, taken) } : named;
    if (await run(() => saveTeam(saved, add), `Saved ${saved.name}.`)) teamGuard.closeSaved();
  }

  async function clearLog() {
    setBusy(true);
    try {
      await clearAgentTasks();
      tasksSeq.current += 1;
      setTasks([]);
      setConfirm(null);
      filter.clear();
      ok("Cleared the task log.");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  return (
    <PageShell className="team" aria-label="Agents">
      <PageHead title="Agents">{TEAM_LEDE}</PageHead>
      <StatusLine note={note} />
      {page?.problem && (
        <p className="status status--error" role="alert">
          The team file breaks a rule: {page.problem}
        </p>
      )}
      {page === null && !note && <SkeletonCard text="Loading your agents…" />}
      {page === null && note?.error && (
        <div className="card-buttons">
          <button
            type="button"
            className="quiet"
            onClick={() => {
              clear();
              setAttempt((n) => n + 1);
            }}
          >
            {LOAD_FAILED_RETRY}
          </button>
        </div>
      )}
      {page && (
        <>
          <section className="team-section" aria-label="Agents">
            <div className="team-section-head">
              <h2>Agents</h2>
              <span className="team-section-meta">
                {page.agents.length} {page.agents.length === 1 ? "agent" : "agents"}
              </span>
            </div>
            <div className="team-new" role="group" aria-label="New agent">
              {KINDS.map((k) => (
                <button
                  key={k.kind}
                  type="button"
                  className="quiet"
                  title={k.hint}
                  disabled={busy}
                  onClick={() => agentGuard.open({ profile: newProfile(k.kind), add: true })}
                >
                  New {k.label.toLowerCase()}
                </button>
              ))}
            </div>
            {agent?.add && (
              <AgentForm
                key={agent.profile.kind}
                draft={agent}
                page={page}
                busy={busy}
                askingDiscard={agentGuard.askingDiscard}
                onDirtyChange={agentGuard.setDirty}
                onSave={(p) => void submitAgent(p, true)}
                onCancel={agentGuard.requestCancel}
                onConfirmDiscard={agentGuard.confirmDiscard}
                onKeepEditing={agentGuard.keepEditing}
                onOpenDevices={onOpenDevices}
              />
            )}
            {page.agents.length === 0 && <p className="empty">{AGENTS_EMPTY}</p>}
            {page.agents.length > 0 && (
              <ul className="rows">
                {page.agents.map((a) => {
                  if (agent && !agent.add && agent.profile.id === a.id) {
                    return (
                      <li key={a.id}>
                        <AgentForm
                          draft={agent}
                          page={page}
                          busy={busy}
                          askingDiscard={agentGuard.askingDiscard}
                          onDirtyChange={agentGuard.setDirty}
                          onSave={(p) => void submitAgent(p, false)}
                          onCancel={agentGuard.requestCancel}
                          onConfirmDiscard={agentGuard.confirmDiscard}
                          onKeepEditing={agentGuard.keepEditing}
                          onOpenDevices={onOpenDevices}
                        />
                      </li>
                    );
                  }
                  const teamName = a.team ? (page.teams.find((t) => t.id === a.team)?.name ?? a.team) : "";
                  const meta = [
                    ACCESS_LABELS[a.access],
                    teamName,
                    a.desktop ? "desktop" : "",
                    sharedLabel(a),
                  ]
                    .filter(Boolean)
                    .join(" · ");
                  return (
                    <li key={a.id} className="card team-agent" aria-label={a.name}>
                      <div className="team-card-head">
                        <div className="card-title">{a.name}</div>
                        <span className="team-pill team-pill--ok">
                          <span className="team-dot" aria-hidden="true" />
                          {kindLabel(a.kind)}
                        </span>
                      </div>
                      {meta && <div className="card-status">{meta}</div>}
                      {a.about && <p className="team-about">{a.about.split("\n")[0]}</p>}
                      {(a.talks_to?.length ?? 0) > 0 && (
                        <p className="team-about">Talks to {a.talks_to?.map(name).join(", ")}</p>
                      )}
                      {confirm !== "log" && confirm?.kind === "agent" && confirm.id === a.id ? (
                        <ConfirmRow
                          question={`Remove ${a.name}?`}
                          detail={removeDetail(a, page)}
                          action="Remove"
                          busy={busy}
                          onConfirm={() =>
                            void run(() => removeAgent(a.id), `Removed ${a.name}.`)
                          }
                          onCancel={() => setConfirm(null)}
                        />
                      ) : (
                        <div className="card-buttons">
                          {onChat && (
                            <button type="button" className="quiet" onClick={() => onChat(`Ask my agent ${distinctName(a.id, page.agents)}: `)}>
                              Chat
                            </button>
                          )}
                          <button
                            type="button"
                            className="quiet"
                            disabled={busy}
                            onClick={() => agentGuard.open({ profile: a, add: false })}
                          >
                            Edit
                          </button>
                          <button
                            type="button"
                            className="quiet team-remove-btn"
                            disabled={busy}
                            onClick={() => setConfirm({ kind: "agent", id: a.id })}
                          >
                            Remove
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          <section className="team-section" aria-label="Teams">
            <div className="team-section-head">
              <h2>Teams</h2>
              <span className="team-section-meta">
                {page.teams.length} {page.teams.length === 1 ? "team" : "teams"}
              </span>
            </div>
            <p className="team-about">{TEAM_RULE}</p>
            {!team?.add && (
              <div className="card-buttons">
                <button
                  type="button"
                  className="quiet"
                  disabled={busy || !freeLead}
                  title={
                    freeLead
                      ? undefined
                      : page.agents.length === 0
                        ? "Make an agent to lead it first"
                        : "Every agent already leads a team"
                  }
                  onClick={() =>
                    teamGuard.open({ team: { id: "", name: "", lead: freeLead?.id ?? "" }, add: true })
                  }
                >
                  New team
                </button>
              </div>
            )}
            {team?.add && (
              <TeamForm
                draft={team}
                page={page}
                busy={busy}
                askingDiscard={teamGuard.askingDiscard}
                onDirtyChange={teamGuard.setDirty}
                onSave={(t) => void submitTeam(t, true)}
                onCancel={teamGuard.requestCancel}
                onConfirmDiscard={teamGuard.confirmDiscard}
                onKeepEditing={teamGuard.keepEditing}
              />
            )}
            {page.teams.length > 0 && (
              <ul className="rows">
                {page.teams.map((t) => {
                  const memberCount = page.agents.filter((a) => a.team === t.id).length;
                  return team && !team.add && team.team.id === t.id ? (
                    <li key={t.id}>
                      <TeamForm
                        draft={team}
                        page={page}
                        busy={busy}
                        askingDiscard={teamGuard.askingDiscard}
                        onDirtyChange={teamGuard.setDirty}
                        onSave={(next) => void submitTeam(next, false)}
                        onCancel={teamGuard.requestCancel}
                        onConfirmDiscard={teamGuard.confirmDiscard}
                        onKeepEditing={teamGuard.keepEditing}
                      />
                    </li>
                  ) : (
                    <li key={t.id} className="card team-team" aria-label={t.name}>
                      <div className="team-card-head">
                        <div className="card-title">{t.name}</div>
                        <span className="team-pill">
                          {memberCount} {memberCount === 1 ? "member" : "members"}
                        </span>
                      </div>
                      <div className="card-status">
                        Led by {name(t.lead)} · {memberCount} on it
                      </div>
                      {confirm !== "log" && confirm?.kind === "team" && confirm.id === t.id ? (
                        <ConfirmRow
                          question={`Remove ${t.name}?`}
                          detail="Its agents stay, on no team."
                          action="Remove"
                          busy={busy}
                          onConfirm={() => void run(() => removeTeam(t.id), `Removed ${t.name}.`)}
                          onCancel={() => setConfirm(null)}
                        />
                      ) : (
                        <div className="card-buttons">
                          <button
                            type="button"
                            className="quiet"
                            disabled={busy}
                            onClick={() => teamGuard.open({ team: t, add: false })}
                          >
                            Edit
                          </button>
                          <button
                            type="button"
                            className="quiet team-remove-btn"
                            disabled={busy}
                            onClick={() => setConfirm({ kind: "team", id: t.id })}
                          >
                            Remove
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </>
      )}

      <section className="team-section" aria-label="Task log section">
        <div className="team-section-head">
          <h2>Task log</h2>
          {tasks !== null && (
            <span className="team-section-meta">
              {filter.active && `${filter.matches.length} of `}
              {tasks.length} {tasks.length === 1 ? "entry" : "entries"}
            </span>
          )}
        </div>
        {tasks === null && <SkeletonCard text="Loading the task log…" />}
        {tasks?.length === 0 && <p className="empty">{TASKS_EMPTY}</p>}
        {tasks && tasks.length > 0 && (
          <>
            {confirm === "log" ? (
              <ConfirmRow
                question="Clear the task log?"
                action="Clear"
                busy={busy}
                onConfirm={() => void clearLog()}
                onCancel={() => setConfirm(null)}
              />
            ) : (
              <div className="card-buttons">
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => setConfirm("log")}
                >
                  Clear log
                </button>
              </div>
            )}
            <TaskLogFilter filter={filter} agentLabel={(id) => distinctName(id, page?.agents ?? [])} />
            {filter.matches.length === 0 ? (
              <p className="empty">{NO_MATCHING_TASKS}</p>
            ) : (
              <ul className="rows" aria-label="Task log">
                {filter.matches.map((t) => {
                  const who =
                    t.from === "person"
                      ? "You"
                      : "agent" in t.from
                        ? name(t.from.agent)
                        : "A paired computer";
                  const endedText = new Date(t.ended_ms).toLocaleString(undefined, {
                    month: "short",
                    day: "numeric",
                    hour: "numeric",
                    minute: "2-digit",
                  });
                  const taskMeta = [`${who} asked ${name(t.to)}`, endedText].filter(Boolean).join(" · ");
                  return (
                    <li key={t.id} className="card team-task" aria-label={`${who} asked ${name(t.to)}`}>
                      <div className="team-card-head">
                        <div className="card-title">{t.asked}</div>
                        <span className={`team-pill${PILL_CLASSES[TASK_OUTCOMES[t.state]] ?? ""}`}>
                          <span className="team-dot" aria-hidden="true" />
                          {STATE_LABELS[t.state]}
                        </span>
                      </div>
                      <div className="card-status">{taskMeta}</div>
                      {t.reply && (
                        <details>
                          <summary>{t.state === "TASK_STATE_COMPLETED" ? "Answer" : "Why"}</summary>
                          <p className="team-reply">{t.reply}</p>
                        </details>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </>
        )}
      </section>
    </PageShell>
  );
}

function AgentForm({
  draft,
  page,
  busy,
  askingDiscard,
  onDirtyChange,
  onSave,
  onCancel,
  onConfirmDiscard,
  onKeepEditing,
  onOpenDevices,
}: {
  draft: AgentDraft;
  page: TeamPage;
  busy: boolean;
  askingDiscard: boolean;
  onDirtyChange: (dirty: boolean) => void;
  onSave: (profile: AgentProfile) => void;
  onCancel: () => void;
  onConfirmDiscard: () => void;
  onKeepEditing: () => void;
  onOpenDevices?: () => void;
}) {
  const [p, setP] = useState(draft.profile);
  // Null until read, and where there's no hub to share from (a phone).
  const [computers, setComputers] = useState<PairedComputer[] | null>(null);
  // When the list was read, for its "Last used" lines.
  const [readAt, setReadAt] = useState(0);
  const set = (patch: Partial<AgentProfile>) => setP((now) => ({ ...now, ...patch }));
  const customer = p.kind === "customer";
  const others = page.agents.filter((a) => a.id !== p.id);
  const leads = page.teams.some((t) => t.lead === p.id);
  const nameRef = useRef<HTMLInputElement>(null);
  const talks = p.talks_to ?? [];
  const label = kindLabel(p.kind);
  const picked = sharedWith(p);
  // A computer unpaired since keeps its tick until the person clears it.
  const gone = computers ? picked.filter((id) => !computers.some((c) => c.id === id)) : [];
  const dirty = agentProfileChanged(p, draft.profile);

  useEffect(() => {
    onDirtyChange(dirty);
  }, [dirty, onDirtyChange]);

  useEffect(() => () => onDirtyChange(false), [onDirtyChange]);

  const focused = useRef(false);
  // Once: the effect runs again each time the page is shown, and would scroll a
  // form the person left part way down (a trip to Devices) back to the top.
  useEffect(() => {
    if (focused.current) return;
    focused.current = true;
    nameRef.current?.focus();
  }, []);

  useEffect(() => {
    let live = true;
    pairedComputers().then(
      (list) => {
        if (!live) return;
        setComputers(list);
        setReadAt(Date.now());
      },
      () => {
        if (live) setComputers(null);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  function pick(id: string, on: boolean) {
    const next = on ? [...picked, id] : picked.filter((c) => c !== id);
    set({ share: next.length > 0, share_with: next });
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!p.name.trim() || busy) return;
    // Something removed while the form was open isn't sent back.
    const kept = { ...p };
    if (p.talks_to) kept.talks_to = p.talks_to.filter((id) => others.some((a) => a.id === id));
    if (p.team && !page.teams.some((t) => t.id === p.team)) kept.team = "";
    onSave(kept);
  }

  return (
    <form
      className="card team-form"
      aria-label={draft.add ? `New ${label.toLowerCase()}` : `Edit ${draft.profile.name}`}
      onSubmit={submit}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onCancel();
        }
      }}
    >
      <div className="card-status">{label}</div>
      <label>
        Name
        <input
          ref={nameRef}
          value={p.name}
          maxLength={60}
          onChange={(e) => set({ name: e.target.value })}
        />
      </label>
      <label>
        How it works and what it knows
        <textarea
          value={p.about}
          rows={3}
          maxLength={4000}
          onChange={(e) => set({ about: e.target.value })}
        />
      </label>
      <label>
        Access
        <select
          value={customer ? "read_only" : p.access}
          disabled={customer}
          onChange={(e) => set({ access: e.target.value as AgentAccess })}
        >
          {(Object.keys(ACCESS_LABELS) as AgentAccess[]).map((a) => (
            <option key={a} value={a}>
              {ACCESS_LABELS[a]}
            </option>
          ))}
        </select>
      </label>
      {!customer && (
        <label className="team-check">
          <input
            type="checkbox"
            checked={p.desktop}
            onChange={(e) => set({ desktop: e.target.checked })}
          />
          May use this computer's desktop when you allow it
        </label>
      )}
      {!customer && others.length > 0 && (
        <fieldset>
          <legend>Talks to</legend>
          {others.map((a) => (
            <label key={a.id} className="team-check">
              <input
                type="checkbox"
                checked={talks.includes(a.id)}
                onChange={(e) =>
                  set({
                    talks_to: e.target.checked
                      ? [...talks, a.id]
                      : talks.filter((id) => id !== a.id),
                  })
                }
              />
              {a.name}
            </label>
          ))}
        </fieldset>
      )}
      {computers && (
        <fieldset>
          <legend>{SHARE_LEGEND}</legend>
          {computers.length === 0 && gone.length === 0 && (
            <div className="team-hint">
              <p className="empty">{NO_COMPUTERS}</p>
              {onOpenDevices && (
                <button type="button" className="quiet" onClick={onOpenDevices}>
                  {OPEN_DEVICES}
                </button>
              )}
            </div>
          )}
          {paused(p) && <p className="team-about">{SHARE_PAUSED}</p>}
          {computers.map((c) => (
            <label key={c.id} className="team-check">
              <input
                type="checkbox"
                checked={picked.includes(c.id)}
                onChange={(e) => pick(c.id, e.target.checked)}
              />
              {computerLabel(c, computers, readAt)}
            </label>
          ))}
          {gone.map((id) => (
            <label key={id} className="team-check">
              <input type="checkbox" checked onChange={(e) => pick(id, e.target.checked)} />
              {`${GONE_COMPUTER} · ${idTail(id)}`}
            </label>
          ))}
        </fieldset>
      )}
      {page.teams.length > 0 && (
        <label>
          Team
          <select
            value={p.team ?? ""}
            disabled={leads}
            title={leads ? LEADS_TEAM : undefined}
            onChange={(e) => set({ team: e.target.value })}
          >
            <option value="">No team</option>
            {page.teams.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </select>
        </label>
      )}
      {page.tiers.length > 0 && (
        <label>
          Models
          <select value={p.model_tier ?? ""} onChange={(e) => set({ model_tier: e.target.value })}>
            <option value="">Any model</option>
            {page.tiers.map((t) => (
              <option key={t} value={t}>
                {t}
              </option>
            ))}
          </select>
        </label>
      )}
      {askingDiscard ? (
        <ConfirmRow
          question={DISCARD_QUESTION}
          action="Discard"
          busy={busy}
          onConfirm={onConfirmDiscard}
          onCancel={onKeepEditing}
        />
      ) : (
        <div className="card-buttons">
          <button type="submit" className="primary" disabled={busy || !p.name.trim()}>
            {draft.add ? `Make ${label.toLowerCase()}` : "Save"}
          </button>
          <button type="button" className="quiet" onClick={onCancel}>
            Cancel
          </button>
        </div>
      )}
    </form>
  );
}

function TeamForm({
  draft,
  page,
  busy,
  askingDiscard,
  onDirtyChange,
  onSave,
  onCancel,
  onConfirmDiscard,
  onKeepEditing,
}: {
  draft: TeamDraft;
  page: TeamPage;
  busy: boolean;
  askingDiscard: boolean;
  onDirtyChange: (dirty: boolean) => void;
  onSave: (team: AgentTeam) => void;
  onCancel: () => void;
  onConfirmDiscard: () => void;
  onKeepEditing: () => void;
}) {
  const [t, setT] = useState(draft.team);
  const nameRef = useRef<HTMLInputElement>(null);
  const dirty = teamChanged(t, draft.team);
  useEffect(() => {
    onDirtyChange(dirty);
  }, [dirty, onDirtyChange]);
  useEffect(() => () => onDirtyChange(false), [onDirtyChange]);
  useEffect(() => nameRef.current?.focus(), []);
  // An agent leads one team at most.
  const leads = page.agents.filter(
    (a) => !page.teams.some((other) => other.lead === a.id && other.id !== draft.team.id),
  );

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!t.name.trim() || !t.lead || busy) return;
    onSave(t);
  }

  return (
    <form
      className="card team-form"
      aria-label={draft.add ? "New team" : `Edit ${draft.team.name}`}
      onSubmit={submit}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onCancel();
        }
      }}
    >
      <label>
        Name
        <input
          ref={nameRef}
          value={t.name}
          maxLength={60}
          onChange={(e) => setT((now) => ({ ...now, name: e.target.value }))}
        />
      </label>
      <label>
        Lead
        <select
          value={t.lead}
          onChange={(e) => setT((now) => ({ ...now, lead: e.target.value }))}
        >
          {leads.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name}
            </option>
          ))}
        </select>
      </label>
      {askingDiscard ? (
        <ConfirmRow
          question={DISCARD_QUESTION}
          action="Discard"
          busy={busy}
          onConfirm={onConfirmDiscard}
          onCancel={onKeepEditing}
        />
      ) : (
        <div className="card-buttons">
          <button type="submit" className="primary" disabled={busy || !t.name.trim() || !t.lead}>
            {draft.add ? "Make team" : "Save"}
          </button>
          <button type="button" className="quiet" onClick={onCancel}>
            Cancel
          </button>
        </div>
      )}
    </form>
  );
}
