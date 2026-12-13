import {
  Activity,
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  codeBuiltins,
  codeDiff,
  codePanelState,
  codeRepo,
  codeRunStop,
  codeSessionBind,
  codeSessionLead,
  codeSessionLeft,
  codeSessionResume,
  loadChat,
  type CodeLeftOff,
  type CodePanelState,
  codeTestPlan,
  codeTestRun,
  codeRangeChanges,
  codeRangeDiff,
  codeTurnMark,
  onCodeRun,
  type CodeBuiltin,
  type CodeChanged,
  type CodeDiff,
  type CodeRangeChanges,
  type CodeOverriddenBy,
  type CodeRepo,
} from "./api";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import {
  CODE_REVIEW_JSON_SCHEMA,
  codeReviewPrompt,
  codeReviewShown,
  parseCodeReview,
  type ReviewFinding,
  type ReviewOutput,
  type ReviewSeverity,
} from "./codeReview";
import { errorText } from "./errorText";
import { CodeReviewPanel } from "./ReviewPanel";
import { Agents } from "./Agents";
import { Chat, newConversationId, type Prefill } from "./Chat";
import { CodeDeploy } from "./CodeDeploy";
import { BoardWatchPanel } from "./BoardWatchPanel";
import { CodePanelSettings } from "./CodePanelSettings";
import { CodeProjects, folderName } from "./CodeProjects";
import type { View } from "./Palette";
import { CodeShip } from "./CodeShip";
import { CodeRevert } from "./CodeRevert";
import { inShell } from "./transport";
import { VstackSyncBar } from "./VstackSync";
import { StatusLine, useNote } from "./ui";
import { DiffView, readDiffLayout, writeDiffLayout } from "./features/diff/DiffView";
import { DIFF_RANGES, type DiffLayout, type DiffRange } from "./features/diff/diffModel";
import "./features/code/Code.css";

/** Right-column panes (former under-stack panels). */
export type CodeSideTab = "projects" | "editor" | "tests" | "skills" | "helpers" | "settings";

export const CODE_SIDE_TABS: { id: CodeSideTab; label: string }[] = [
  { id: "projects", label: "Projects" },
  { id: "editor", label: "Editor" },
  { id: "tests", label: "Tests" },
  { id: "skills", label: "Skills" },
  { id: "helpers", label: "Helpers" },
  { id: "settings", label: "Settings" },
];

export const CODE_HELPERS = "Helpers";

/** Remembered Code window side tab. Default Projects (first launch / clear). */
export const CODE_SIDE_TAB_KEY = "code.sideTab";
export const CODE_SIDE_TAB_DEFAULT: CodeSideTab = "projects";

export function isCodeSideTab(value: string | null | undefined): value is CodeSideTab {
  return CODE_SIDE_TABS.some((tab) => tab.id === value);
}

/** Last side tab, or Projects when none is stored. Mid-session picks survive restart. */
export function readSideTab(): CodeSideTab {
  try {
    const raw = localStorage.getItem(CODE_SIDE_TAB_KEY);
    if (isCodeSideTab(raw)) return raw;
  } catch {
    /* private mode */
  }
  return CODE_SIDE_TAB_DEFAULT;
}

export function writeSideTab(tab: CodeSideTab): void {
  try {
    localStorage.setItem(CODE_SIDE_TAB_KEY, tab);
  } catch {
    /* private mode */
  }
}

/** Remembered agent column width (% of the Code tab). Default 50%. */
export const CODE_AGENT_WIDTH_KEY = "code.agentWidthPct";
export const CODE_AGENT_WIDTH_DEFAULT = 50;
export const CODE_AGENT_WIDTH_MIN = 40;
export const CODE_AGENT_WIDTH_MAX = 72;

export function readAgentWidthPct(): number {
  try {
    const raw = localStorage.getItem(CODE_AGENT_WIDTH_KEY);
    const n = raw == null ? NaN : Number(raw);
    if (!Number.isFinite(n)) return CODE_AGENT_WIDTH_DEFAULT;
    return Math.min(CODE_AGENT_WIDTH_MAX, Math.max(CODE_AGENT_WIDTH_MIN, n));
  } catch {
    return CODE_AGENT_WIDTH_DEFAULT;
  }
}

// CodeMirror and xterm load only when the tab first shows them.
const CodeEditor = lazy(() => import("./CodeEditor"));
const CodeTerminal = lazy(() => import("./CodeTerminal"));

export const CODE_NOT_REPO = "This project isn't a git repo yet. Open another project above, or ask the agent to start one.";
export const CODE_CLEAN = "No changes since the last commit.";
/** What each diff range says when it lists no files. */
export const RANGE_EMPTY: Record<DiffRange, string> = {
  turn: "The last agent turn changed no files.",
  uncommitted: CODE_CLEAN,
  branch: "This branch has no changes against its base.",
};
export const AGENT_TITLE = "Agent";
/** Under the agent window's title: the folder its session works in. */
export function worksIn(folder: string): string {
  return `Works in ${folderName(folder)}`;
}
export const RESUME = "Resume";

/** The one line under the agent title for a saved checkpoint. */
export function leftOffLine(left: CodeLeftOff): string {
  if (left.next) return `Next: ${left.next}`;
  if (left.blocker) return `Blocked: ${left.blocker}`;
  return `Goal: ${left.goal}`;
}
export const CODE_DESKTOP_ONLY = "The editor and terminal are only in the desktop app.";
export const CODE_BUILTINS = "Built-in skills";
export const CODE_TESTS = "Tests";
export const CODE_NO_COMMAND = "Type a test command to run.";
export const CODE_STOPPED = "Tests stopped.";

/** The label on a built-in row that a same-name skill currently shadows. */
export function overrideLabel(over: CodeOverriddenBy): string {
  // The app's own skills folder keeps its old source id.
  const scope = over.scope === "cabin" ? "app" : over.scope;
  return `overridden by ${scope} skill ${over.name}`;
}

export const CODE_SKILLS_NONE = "No built-in skills match that search.";

/** Built-in rows whose name or description hold `query`, ignoring case. */
export function filterBuiltins(rows: CodeBuiltin[], query: string): CodeBuiltin[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter((row) =>
    [row.name, row.description].some((text) => text.toLowerCase().includes(q)),
  );
}

interface Props {
  /** The Code tab is the one on screen. */
  shown: boolean;
  onOpenSettings: () => void;
  onSignIn?: () => void;
  onOpenView?: (view: View) => boolean | void;
  onOpenPalette?: () => void;
  grokSignIn?: boolean;
  /** The session in the agent window, each time it changes. */
  onSession?: (id: string) => void;
  /** Chats History deleted: the agent window leaves one it is showing. */
  deleted?: { id: string; ids?: string[]; n: number };
  /** Open this saved session in the agent window (from History / palette). */
  open?: { id: string; n: number };
}

/** The Code tab: the project bar, the open project's sessions and its
 * workspace, with the agent window and its tasks beside them. */
export function Code({
  shown,
  onOpenSettings,
  onSignIn,
  onOpenView,
  onOpenPalette,
  grokSignIn,
  onSession,
  deleted,
  open: openAsk,
}: Props) {
  "use memo";
  // Counts project switches: a new value starts the workspace below afresh in
  // the new folder, with nothing kept from the old one.
  const [switches, setSwitches] = useState(0);
  /** Counts commits and pushes made from the Tasks panel, so the workspace reads the repo again. */
  const [shipped, setShipped] = useState(0);
  /** What the agent window is told: a new session, with or without words in
   * its box, or a saved session to open. */
  const [prefill, setPrefill] = useState<Prefill>();
  const [open, setOpen] = useState<{ id: string; n: number }>();
  /** The session in the agent window, and the folder it works in. */
  const [session, setSession] = useState<string>();
  const [folder, setFolder] = useState("");
  /** The session started here, so it has a lead: the Tasks panel follows it live. */
  const [lead, setLead] = useState(false);
  const [left, setLeft] = useState<CodeLeftOff | null>(null);
  const [resumeError, setResumeError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** True when the active project has "Local models only and nonstop coding" on. */
  const [localOnlyRoute, setLocalOnlyRoute] = useState(false);
  /** Counts replies ended, so the Sessions list reads again. */
  const [ended, setEnded] = useState(0);
  /** Sessions deleted from the Code tab, folded into the agent window's delete signal. */
  const [sessionGone, setSessionGone] = useState<{ id: string; ids: string[]; n: number }>();
  const agentDeleted = sessionGone
    ? {
        id: sessionGone.id,
        ids: [...(deleted?.ids ?? (deleted ? [deleted.id] : [])), ...sessionGone.ids],
        n: (deleted?.n ?? 0) + sessionGone.n,
      }
    : deleted;
  const sessionNow = useRef<string>(undefined);
  const busyNow = useRef(false);
  const appFolder = useRef<string>(undefined);
  const [sideTab, setSideTab] = useState<CodeSideTab>(readSideTab);
  const [workspaceVisited, setWorkspaceVisited] = useState(
    () => sideTab === "editor" || sideTab === "tests" || sideTab === "skills",
  );
  const [editorVisited, setEditorVisited] = useState(() => sideTab === "editor");
  const [agentPct, setAgentPct] = useState(readAgentWidthPct);
  const tabRef = useRef<HTMLDivElement>(null);
  const drag = useRef<{ startX: number; startPct: number } | null>(null);
  const awaitingReview = useRef(false);
  const [review, setReview] = useState<ReviewOutput | null>(null);
  const [reviewFilter, setReviewFilter] = useState<ReviewSeverity | "all">("all");
  const [jump, setJump] = useState<{ path: string; line: number; n: number } | null>(null);

  const selectSideTab = useCallback((tab: CodeSideTab) => {
    setSideTab(tab);
    writeSideTab(tab);
    if (tab === "editor" || tab === "tests" || tab === "skills") {
      setWorkspaceVisited(true);
    }
    if (tab === "editor") {
      setEditorVisited(true);
    }
  }, []);
  const { onKeyDown: onSideTabsKeyDown } = useRovingTabs({
    onMove: (index) => {
      const next = CODE_SIDE_TABS[index];
      if (next) {
        selectSideTab(next.id);
        tabRef.current
          ?.querySelector(`#code-side-tab-${next.id}`)
          ?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      }
    },
  });

  /** A new session, with `text` waiting in its box or sent when `opts.send` is set.
   * It has its folder before the agent window shows it. */
  const startSession = useCallback((text: string, opts?: { send?: boolean; shown?: string }) => {
    const id = newConversationId();
    const show = () =>
      setPrefill((now) => ({
        text,
        n: (now?.n ?? 0) + 1,
        conversationId: id,
        ...(opts?.send ? { send: true } : {}),
        ...(opts?.shown ? { shown: opts.shown } : {}),
      }));
    codeSessionBind(id).then(show, show);
  }, []);

  /** The review on screen, its filter and its jump belong to one project. */
  const dropReview = useCallback(() => {
    awaitingReview.current = false;
    setReview(null);
    setReviewFilter("all");
    setJump(null);
  }, []);

  const startReview = useCallback(
    (range: DiffRange = "uncommitted") => {
      dropReview();
      awaitingReview.current = true;
      startSession(codeReviewPrompt(range), { send: true, shown: codeReviewShown(range) });
    },
    [dropReview, startSession],
  );

  /** A message to the lead, sent in the session the agent window shows. */
  const askLead = useCallback((text: string) => {
    const id = sessionNow.current;
    if (id) setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, send: true, conversationId: id }));
  }, []);

  /** Prefill the agent chat box with failing test output so the user can review and send. */
  const askFix = useCallback(
    (cmd: string, output: string) => {
      const tail = output.length > 4000 ? output.slice(-4000) : output;
      const text = `The test command \`${cmd}\` failed. Help me fix the failing tests based on this output:\n\n\`\`\`\n${tail.trim()}\n\`\`\``;
      if (sessionNow.current && !busyNow.current) {
        setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, conversationId: sessionNow.current }));
      } else {
        startSession(text);
      }
    },
    [startSession],
  );

  /** Prefill the agent chat box with one review finding so the user can review and send. */
  const askFixFinding = useCallback(
    (item: ReviewFinding) => {
      const place = item.file ? (item.lineStart === undefined ? item.file : `${item.file}:${item.lineStart}`) : "";
      const parts = [
        `Fix this code review finding (${item.severity})${place ? ` at \`${place}\`` : ""}: **${item.title}**`,
        item.body,
        item.recommendation ? `Recommendation: ${item.recommendation}` : "",
      ].filter(Boolean);
      const text = parts.join("\n\n");
      if (sessionNow.current && !busyNow.current) {
        setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, conversationId: sessionNow.current }));
      } else {
        startSession(text);
      }
    },
    [startSession],
  );

  /** A saved project session: always opens in the agent window. Hangout Chat
   * no longer lists these; Chat and Code keep independent session ids. */
  function openSession(id: string) {
    const show = () => setOpen((now) => ({ id, n: (now?.n ?? 0) + 1 }));
    codeSessionBind(id).then(show, show);
  }

  // History / palette asked to open a project session here.
  const takeOpen = useEffectEvent((id: string) => openSession(id));
  useEffect(() => {
    if (!openAsk) return;
    takeOpen(openAsk.id);
  }, [openAsk]);

  const onConversation = useCallback(
    (id: string) => {
      sessionNow.current = id;
      setSession(id);
      onSession?.(id);
      setFolder("");
      setLead(false);
      setLeft(null);
      setResumeError(null);
      codeSessionBind(id)
        .then((dir) => {
          if (sessionNow.current === id) setFolder(dir);
          return codeSessionLead(id);
        })
        .then(
          (is) => {
            if (sessionNow.current === id) setLead(is);
            return codeSessionLeft(id);
          },
          () => codeSessionLeft(id),
        )
        .then(
          (row) => {
            if (sessionNow.current === id) setLeft(row);
          },
          () => {},
        );
    },
    [onSession],
  );

  const resume = useCallback(() => {
    const id = sessionNow.current;
    if (!id || busyNow.current) return;
    setResumeError(null);
    codeSessionResume(id).then(
      (text) => {
        if (sessionNow.current !== id) return;
        setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, send: true, conversationId: id }));
      },
      (err) => {
        if (sessionNow.current !== id) return;
        setResumeError(errorText(err));
      },
    );
  }, []);

  const onRan = useCallback(() => setEnded((n) => n + 1), []);

  const onBusy = useCallback((now: boolean) => {
    const endedTurn = busyNow.current && !now;
    // "Last turn" in the diff compares with the files as this turn starts.
    if (now && !busyNow.current) void codeTurnMark().catch(() => {});
    busyNow.current = now;
    setBusy(now);
    if (!now) setEnded((n) => n + 1);
    if (!endedTurn || !awaitingReview.current) return;
    const id = sessionNow.current;
    if (!id) return;
    awaitingReview.current = false;
    loadChat(id).then(
      (transcript) => {
        // Review only puts its prompt in the box: a turn the person sent
        // without it is not the review.
        const asked = [...transcript.lines].reverse().find((line) => line.role === "user");
        if (!asked?.text.includes(CODE_REVIEW_JSON_SCHEMA)) return;
        const last = [...transcript.lines].reverse().find((line) => line.role === "assistant");
        if (!last) {
          setReview({ kind: "markdown", text: "No review reply yet." });
          return;
        }
        setReview(parseCodeReview(last.text));
      },
      (err) => {
        setReview({ kind: "markdown", text: String(err) });
      },
    );
  }, []);

  const onPanelState = useCallback((next: CodePanelState) => {
    setLocalOnlyRoute(Boolean(next?.settings?.codeLocalOnly));
  }, []);

  // Refresh the active project's route chip whenever the project switches or a turn ends.
  useEffect(() => {
    let active = true;
    codePanelState().then(
      (next) => {
        if (active && next?.settings) setLocalOnlyRoute(next.settings.codeLocalOnly);
      },
      () => {},
    );
    return () => {
      active = false;
    };
  }, [switches, folder]);

  // A finished turn writes a new checkpoint. Read it again for the session
  // still on screen.
  useEffect(() => {
    const id = session;
    if (!id || ended === 0) return;
    codeSessionLeft(id).then(
      (row) => {
        if (sessionNow.current === id) setLeft(row);
      },
      () => {},
    );
  }, [ended, session]);

  // The app works in another folder than when this tab last looked (a switch
  // here, or a project bound in chat): the old project's review goes, and the
  // agent window starts a session there. A reply still running keeps its
  // session and its folder.
  // With no open project, the window stays on Projects (restart default),
  // not a mid-session Editor/Helpers/Tests/Skills pick from last time.
  const onFolder = useCallback(
    (next: string) => {
      const before = appFolder.current;
      appFolder.current = next;
      if (!next.trim()) {
        setSideTab((tab) => {
          if (tab === "projects") return tab;
          writeSideTab("projects");
          return "projects";
        });
      }
      if (before === undefined || before === next) return;
      dropReview();
      if (!busyNow.current) startSession("");
    },
    [dropReview, startSession],
  );

  function onSplitDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return;
    event.preventDefault();
    drag.current = { startX: event.clientX, startPct: agentPct };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  }

  function onSplitMove(event: ReactPointerEvent<HTMLDivElement>) {
    const start = drag.current;
    const root = tabRef.current;
    if (!start || !root) return;
    const width = root.getBoundingClientRect().width;
    if (width < 1) return;
    const deltaPct = ((event.clientX - start.startX) / width) * 100;
    const next = Math.min(CODE_AGENT_WIDTH_MAX, Math.max(CODE_AGENT_WIDTH_MIN, start.startPct + deltaPct));
    setAgentPct(next);
  }

  function onSplitUp(event: ReactPointerEvent<HTMLDivElement>) {
    if (!drag.current) return;
    drag.current = null;
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      /* already released */
    }
    setAgentPct((pct) => {
      try {
        localStorage.setItem(CODE_AGENT_WIDTH_KEY, String(Math.round(pct * 10) / 10));
      } catch {
        /* private mode */
      }
      return pct;
    });
  }

  return (
    <div
      ref={tabRef}
      className="page-shell code-tab"
      data-layout-shell="true"
      hidden={!shown}
      style={{ ["--code-agent-pct" as string]: `${agentPct}%` }}
    >
      {/* Outside <Activity>, like Chat: hidden there, its listeners would
          stop and a reply landing on another tab would be lost. */}
      <aside className="code-agent" aria-label="Agent window">
        <header className="code-head">
          <div className="code-agent-title-group">
            <h3>{AGENT_TITLE}</h3>
            {localOnlyRoute && (
              <span className="code-route-chip local" data-route="local" aria-label="Model route: Local">
                Local
              </span>
            )}
            {folder && (
              <span className="note" title={folder}>
                {worksIn(folder)}
              </span>
            )}
          </div>
          {left && (
            <div className="code-agent-meta">
              <span className="note" title={left.goal}>
                {leftOffLine(left)}
              </span>
              <button type="button" className="quiet code-agent-resume" disabled={busy} onClick={resume}>
                {RESUME}
              </button>
            </div>
          )}
          {resumeError && (
            <p className="note warn code-agent-resume-error" role="alert">
              {resumeError}
            </p>
          )}
        </header>
        <Chat
          embedded
          active={shown}
          prefill={prefill}
          open={open}
          onConversation={onConversation}
          onBusy={onBusy}
          onRan={onRan}
          deleted={agentDeleted}
          onOpenSettings={onOpenSettings}
          onSignIn={onSignIn}
          onOpenView={onOpenView}
          onOpenPalette={onOpenPalette}
          grokSignIn={grokSignIn}
        />
      </aside>
      <div
        className="code-split-handle"
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize agent and editor"
        aria-valuenow={Math.round(agentPct)}
        aria-valuemin={CODE_AGENT_WIDTH_MIN}
        aria-valuemax={CODE_AGENT_WIDTH_MAX}
        tabIndex={0}
        onPointerDown={onSplitDown}
        onPointerMove={onSplitMove}
        onPointerUp={onSplitUp}
        onPointerCancel={onSplitUp}
        onDoubleClick={() => {
          setAgentPct(CODE_AGENT_WIDTH_DEFAULT);
          try {
            localStorage.setItem(CODE_AGENT_WIDTH_KEY, String(CODE_AGENT_WIDTH_DEFAULT));
          } catch {
            /* private mode */
          }
        }}
        onKeyDown={(e) => {
          if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
          e.preventDefault();
          const step = e.key === "ArrowLeft" ? -2 : 2;
          setAgentPct((pct) => {
            const next = Math.min(CODE_AGENT_WIDTH_MAX, Math.max(CODE_AGENT_WIDTH_MIN, pct + step));
            try {
              localStorage.setItem(CODE_AGENT_WIDTH_KEY, String(next));
            } catch {
              /* private mode */
            }
            return next;
          });
        }}
      />
      <Activity mode={shown ? "visible" : "hidden"}>
        <section className="code code-side" aria-label="Code">
          <div
            className="code-side-tabs"
            role="tablist"
            aria-label="Code panels"
            onKeyDown={onSideTabsKeyDown}
          >
            {CODE_SIDE_TABS.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                id={`code-side-tab-${tab.id}`}
                aria-selected={sideTab === tab.id}
                aria-controls={`code-side-panel-${tab.id}`}
                tabIndex={sideTab === tab.id ? 0 : -1}
                onClick={(event) => {
                  selectSideTab(tab.id);
                  event.currentTarget.scrollIntoView?.({ block: "nearest", inline: "nearest" });
                }}
              >
                {tab.label}
              </button>
            ))}
          </div>
          <div
            className="code-side-panel"
            role="tabpanel"
            id={`code-side-panel-${sideTab}`}
            aria-labelledby={`code-side-tab-${sideTab}`}
          >
            {/* Keep Projects mounted so folder/session refresh still lands
                while another side tab is open. */}
            <div className="code-projects-host" hidden={sideTab !== "projects"}>
              <CodeProjects
                onSwitched={() => {
                  dropReview();
                  setWorkspaceVisited(sideTab === "editor" || sideTab === "tests" || sideTab === "skills");
                  setEditorVisited(sideTab === "editor");
                  setSwitches((n) => n + 1);
                }}
                onNewSession={() => startSession("")}
                onOpenSession={openSession}
                onImportClaude={(context) => {
                  if (sessionNow.current && !busyNow.current) {
                    setPrefill((now) => ({
                      text: context,
                      n: (now?.n ?? 0) + 1,
                      conversationId: sessionNow.current,
                    }));
                  } else {
                    startSession(context);
                  }
                }}
                onFolder={onFolder}
                agentBusy={busy}
                openSession={session}
                onSessionDeleted={(id) =>
                  setSessionGone((now) => ({
                    id,
                    ids: [...(now?.ids ?? []), id],
                    n: (now?.n ?? 0) + 1,
                  }))
                }
                onSessionRestored={(id) =>
                  setSessionGone((now) =>
                    now ? { ...now, ids: now.ids.filter((item) => item !== id) } : now,
                  )
                }
                refresh={ended}
              />
            </div>
            {/* Keep Helpers mounted while the Code tab shows so live task
                updates still land when another side tab is open. */}
            <div className="code-helpers-host" hidden={sideTab !== "helpers"}>
              <Agents
                conversationId={session}
                active={shown}
                live={lead}
                onAsk={lead ? askLead : undefined}
                onShipped={() => setShipped((n) => n + 1)}
              />
            </div>
            {sideTab === "settings" && (
              <>
                <BoardWatchPanel key={`board-${switches}`} refresh={ended} />
                <CodePanelSettings
                  key={switches}
                  refresh={ended}
                  onState={onPanelState}
                  onRestored={() => setShipped((n) => n + 1)}
                />
              </>
            )}
            {workspaceVisited && (
              <div
                className="code-workspace-host"
                hidden={sideTab !== "editor" && sideTab !== "tests" && sideTab !== "skills"}
              >
                <CodeWorkspace
                  key={switches}
                  agentBusy={busy}
                  onReview={startReview}
                  onAskFix={askFix}
                  onDismissReview={dropReview}
                  onFixFinding={askFixFinding}
                  review={review}
                  reviewFilter={reviewFilter}
                  onReviewFilter={setReviewFilter}
                  jump={jump}
                  onJump={(file, line) => {
                    selectSideTab("editor");
                    setJump((now) => ({ path: file, line, n: (now?.n ?? 0) + 1 }));
                  }}
                  shipped={shipped}
                  shown={shown}
                  editorVisited={editorVisited}
                  tab={sideTab === "tests" || sideTab === "skills" ? sideTab : "editor"}
                />
              </div>
            )}
          </div>
        </section>
      </Activity>
    </div>
  );
}

/** The open project's repo, its changed files and one file's diff, an editor and a terminal, plus built-in skills and a test runner.
 * `shipped` counts commits and pushes made from the Tasks panel: each one reads the repo again. */
function CodeWorkspace({
  agentBusy,
  onReview,
  onAskFix,
  onDismissReview,
  onFixFinding,
  review,
  reviewFilter,
  onReviewFilter,
  jump,
  onJump,
  shipped = 0,
  shown = true,
  editorVisited,
  tab,
}: {
  agentBusy: boolean;
  onReview: (range: DiffRange) => void;
  onAskFix: (cmd: string, output: string) => void;
  onDismissReview: () => void;
  onFixFinding: (item: ReviewFinding) => void;
  review: ReviewOutput | null;
  reviewFilter: ReviewSeverity | "all";
  onReviewFilter: (next: ReviewSeverity | "all") => void;
  jump: { path: string; line: number; n: number } | null;
  onJump: (file: string, line: number) => void;
  shipped?: number;
  shown?: boolean;
  editorVisited: boolean;
  tab: "editor" | "tests" | "skills";
}) {
  "use memo";
  const [repo, setRepo] = useState<CodeRepo | null>(null);
  const [diff, setDiff] = useState<CodeDiff | null>(null);
  const [range, setRange] = useState<DiffRange>("uncommitted");
  // The files of the turn or branch range, or why it can't be shown.
  const [ranged, setRanged] = useState<CodeRangeChanges | { error: string } | null>(null);
  const [layout, setLayout] = useState<DiffLayout>(readDiffLayout);
  const [builtins, setBuiltins] = useState<CodeBuiltin[] | null>(null);
  const [skillQuery, setSkillQuery] = useState("");
  const [openSkill, setOpenSkill] = useState<CodeBuiltin | null>(null);
  const { note, fail: failNote, clear: clearNote } = useNote();
  const [busy, setBusy] = useState(false);
  const [command, setCommand] = useState("");
  const [running, setRunning] = useState(false);
  const [log, setLog] = useState("");
  const [runNote, setRunNote] = useState<string | null>(null);
  const [lastTestFailed, setLastTestFailed] = useState(false);
  const [activityKey, setActivityKey] = useState(0);
  const [stopping, setStopping] = useState(false);
  // Counts Refresh presses, for the editor's file list.
  const [refreshes, setRefreshes] = useState(0);
  // True from a press on Stop until the next run starts.
  const stopAsked = useRef(false);
  const wasAgentBusy = useRef(agentBusy);

  // The file whose diff is on screen, the newest change to that pane, and the
  // newest file picked: an answer to an older one is dropped.
  const openPath = useRef<string | null>(null);
  const diffAsk = useRef(0);
  const picked = useRef(0);
  const rangeNow = useRef<DiffRange>("uncommitted");
  const rangeAsk = useRef(0);

  const fetchDiff = useCallback((path: string) => {
    const which = rangeNow.current;
    return which === "uncommitted" ? codeDiff(path) : codeRangeDiff(path, which);
  }, []);

  /** The files the range on screen lists: the repo's own, or the turn's or branch's, read again. Null when a newer read took over. */
  const rangeFiles = useCallback(async (next: CodeRepo): Promise<CodeChanged[] | null> => {
    const which = rangeNow.current;
    if (which === "uncommitted") return next.files;
    const ask = ++rangeAsk.current;
    const read = await codeRangeChanges(which).catch((err: unknown) => ({ error: String(err) }));
    if (ask !== rangeAsk.current || which !== rangeNow.current) return null;
    setRanged(read);
    return "files" in read ? read.files : [];
  }, []);

  /** Read the open diff again, or close it when its file is no longer changed. */
  const rereadDiff = useCallback(async (files: CodeChanged[] | null) => {
    const path = openPath.current;
    if (path === null || files === null) return;
    const ask = ++diffAsk.current;
    const next = files.some((f) => f.path === path) ? await fetchDiff(path).catch(() => null) : null;
    if (ask !== diffAsk.current) return;
    if (!next) openPath.current = null;
    setDiff(next);
  }, [fetchDiff]);

  const showRepo = useCallback(
    async (next: CodeRepo) => {
      setRepo(next);
      await rereadDiff(await rangeFiles(next));
    },
    [rangeFiles, rereadDiff],
  );

  const load = useCallback(async () => {
    setBusy(true);
    clearNote();
    setRefreshes((n) => n + 1);
    try {
      const [next, skills] = await Promise.all([codeRepo(), codeBuiltins()]);
      setBuiltins(skills);
      setOpenSkill((open) => (open && skills.some((s) => s.name === open.name) ? skills.find((s) => s.name === open.name) ?? null : null));
      await showRepo(next);
    } catch (err) {
      failNote(err);
    }
    setBusy(false);
  }, [clearNote, failNote, showRepo]);

  const onShipped = useCallback(() => {
    void load();
  }, [load]);

  const onReverted = useCallback(() => {
    setActivityKey((n) => n + 1);
    void load();
  }, [load]);

  const onDeployed = useCallback(() => {
    setActivityKey((n) => n + 1);
  }, []);

  const closeDiff = useCallback(() => {
    openPath.current = null;
    diffAsk.current += 1;
    picked.current += 1;
    setDiff(null);
  }, []);

  // Runs each time the tab shows. A command typed over the planned one stays;
  // untouched, the box takes the fresh plan.
  const planned = useRef("");
  const showPlan = useEffectEvent((plan: { command: string }) => {
    if (command === planned.current) setCommand(plan.command);
    planned.current = plan.command;
  });

  // A commit or push from the Tasks panel changed the files list and the branch.
  useEffect(() => {
    if (shipped === 0) return;
    codeRepo().then(
      (next) => void showRepo(next),
      failNote,
    );
  }, [shipped, showRepo, failNote]);

  // A finished agent turn updates changed files across all ranges and refreshes the editor.
  useEffect(() => {
    const finished = wasAgentBusy.current && !agentBusy;
    wasAgentBusy.current = agentBusy;
    if (!finished) return;
    const timer = window.setTimeout(() => setRefreshes((n) => n + 1), 0);
    codeRepo().then(
      (next) => void showRepo(next),
      failNote,
    );
    return () => window.clearTimeout(timer);
  }, [agentBusy, showRepo, failNote]);

  useEffect(() => {
    codeRepo().then(
      (next) => void showRepo(next),
      failNote,
    );
    codeBuiltins().then(setBuiltins, failNote);
    codeTestPlan().then(
      (plan) => showPlan(plan),
      failNote,
    );
  }, [showRepo, failNote]);

  useEffect(() => {
    let gone = false;
    let unlisten = () => {};
    void onCodeRun((chunk) => {
      if (gone || !chunk.text) return;
      setLog((log) => log + chunk.text);
    }).then(
      (off) => {
        if (gone) off();
        else unlisten = off;
      },
      () => {},
    );
    return () => {
      gone = true;
      unlisten();
    };
  }, []);

  async function open(path: string) {
    clearNote();
    const pick = ++picked.current;
    try {
      const next = await fetchDiff(path);
      if (pick !== picked.current) return;
      // Only a file that opened takes the pane: a failed pick leaves the diff
      // on screen, and a re-read of it still out, as they were.
      openPath.current = path;
      diffAsk.current += 1;
      setDiff(next);
    } catch (err) {
      if (pick === picked.current) failNote(err);
    }
  }

  function pickRange(which: DiffRange) {
    if (which === rangeNow.current) return;
    rangeNow.current = which;
    setRange(which);
    setRanged(null);
    openPath.current = null;
    diffAsk.current += 1;
    picked.current += 1;
    setDiff(null);
    if (repo) void rangeFiles(repo);
  }

  function pickLayout(next: DiffLayout) {
    setLayout(next);
    writeDiffLayout(next);
  }

  async function requestRun() {
    const trimmed = command.trim();
    if (!trimmed || running) return;
    clearNote();
    setCommand(trimmed);
    await doRun(trimmed);
  }

  async function doRun(cmd: string) {
    setRunning(true);
    setLog("");
    setRunNote(null);
    setLastTestFailed(false);
    stopAsked.current = false;
    try {
      const result = await codeTestRun(cmd);
      if (!result) {
        setRunNote(stopAsked.current ? CODE_STOPPED : "No test result returned.");
      } else {
        setLog(
          result.output + (result.cut ? "\n… cut here; the output is too long to show in full." : ""),
        );
        const stopped = stopAsked.current && result.exit !== 0;
        setLastTestFailed(result.exit !== 0 && !stopped);
        setRunNote(result.exit === 0 ? "Tests passed." : stopped ? CODE_STOPPED : `Tests exited with ${result.exit}.`);
      }
    } catch (err) {
      setLastTestFailed(!stopAsked.current);
      setRunNote(stopAsked.current ? CODE_STOPPED : String(err));
    }
    setRunning(false);
  }

  function clearTests() {
    setLog("");
    setRunNote(null);
    setLastTestFailed(false);
  }

  /** Stop the running tests and everything they started; the run then ends by itself. */
  async function stopRun() {
    setStopping(true);
    // True already when an earlier Stop of this run worked: a later one that fails does not undo it.
    const before = stopAsked.current;
    stopAsked.current = true;
    try {
      // False: nothing was running any more, or the kill failed. The run's own result stands.
      if (!(await codeRunStop())) stopAsked.current = before;
    } catch (err) {
      stopAsked.current = before;
      setRunNote(String(err));
    }
    setStopping(false);
  }

  const sync = repo && (repo.ahead || repo.behind) ? ` · ${repo.ahead} ahead, ${repo.behind} behind` : "";
  const skillShown = builtins ? filterBuiltins(builtins, skillQuery) : [];
  const listed: { files: CodeChanged[]; more: boolean } | null =
    range === "uncommitted" ? repo : ranged && "files" in ranged ? ranged : null;
  const rangeError = range !== "uncommitted" && ranged && "error" in ranged ? ranged.error : null;

  return (
    <>
      <div className="code-tests" hidden={tab !== "tests"}>
        <h3>{CODE_TESTS}</h3>
        <form
          className="code-test-row"
          onSubmit={(e) => {
            e.preventDefault();
            void requestRun();
          }}
        >
          <label>
            Test command
            <input
              value={command}
              spellCheck={false}
              autoComplete="off"
              placeholder="cargo test"
              disabled={running}
              onChange={(e) => setCommand(e.target.value)}
            />
          </label>
          <button
            type="submit"
            className={command.trim() ? "code-run cta" : "code-run"}
            disabled={running || !command.trim()}
          >
            {running ? "Running…" : "Run tests"}
          </button>
          {running && (
            <button type="button" className="quiet" onClick={() => void stopRun()} disabled={stopping}>
              {stopping ? "Stopping…" : "Stop"}
            </button>
          )}
          {!running && (log || runNote) && (
            <button type="button" className="quiet" onClick={clearTests}>
              Clear
            </button>
          )}
          {!running && lastTestFailed && log && (
            <button
              type="button"
              className="quiet"
              disabled={agentBusy}
              onClick={() => onAskFix(command.trim() || "tests", log)}
            >
              Ask agent to fix
            </button>
          )}
        </form>
        {!command.trim() && <p className="note">{CODE_NO_COMMAND}</p>}
        <StatusLine note={tab === "tests" ? note : null} />
        {runNote && (
          <p className="note" role="status">
            {runNote}
          </p>
        )}
        {(log || running) && (
          <pre className="code-log" tabIndex={0} role="log" aria-label="Test output">
            {log || "Running…"}
          </pre>
        )}
      </div>

      <div className="code-skills" hidden={tab !== "skills"}>
        <h3>{CODE_BUILTINS}</h3>
        <VstackSyncBar
          onSynced={() => {
            codeBuiltins().then(setBuiltins, failNote);
          }}
        />
        <div className="card-buttons">
          <input
            type="search"
            aria-label="Filter built-in skills"
            placeholder="Filter by name or description"
            value={skillQuery}
            onChange={(event) => setSkillQuery(event.target.value)}
          />
        </div>
        <StatusLine note={tab === "skills" ? note : null} />
        {!builtins && note && (
          <div className="card-buttons">
            <button type="button" className="cta" onClick={() => void load()} disabled={busy}>
              {busy ? "Retrying…" : "Try again"}
            </button>
          </div>
        )}
        {!builtins && !note && <p className="empty">Loading skills…</p>}
        {builtins && builtins.length === 0 && <p className="empty">No built-in skills in this project.</p>}
        {builtins && builtins.length > 0 && skillShown.length === 0 && (
          <p className="empty">{CODE_SKILLS_NONE}</p>
        )}
        {skillShown.length > 0 && (
          <div className={openSkill ? "code-split" : undefined}>
            <ul className="rows" aria-label={CODE_BUILTINS}>
              {skillShown.map((skill) => (
                <li key={skill.name}>
                  <button
                    type="button"
                    className="code-skill quiet"
                    aria-pressed={openSkill?.name === skill.name}
                    onClick={() => setOpenSkill(skill)}
                  >
                    <span className="card-title">{skill.name}</span>
                    {skill.description && <span className="note">{skill.description}</span>}
                    {skill.overriddenBy && <span className="note">{overrideLabel(skill.overriddenBy)}</span>}
                  </button>
                </li>
              ))}
            </ul>
            {openSkill && skillShown.some((skill) => skill.name === openSkill.name) && (
              <pre className="code-diff" tabIndex={0} role="region" aria-label={`Built-in skill ${openSkill.name}`}>
                {openSkill.body}
              </pre>
            )}
          </div>
        )}
      </div>

      {editorVisited && (
        <CodeEditorSection
          hidden={tab !== "editor"}
          shown={shown && tab === "editor"}
          repo={repo}
          sync={sync}
          busy={busy}
          agentBusy={agentBusy}
          note={tab === "editor" ? note : null}
          range={range}
          ranged={ranged}
          rangeError={rangeError}
          listed={listed}
          diff={diff}
          layout={layout}
          review={review}
          reviewFilter={reviewFilter}
          onReviewFilter={onReviewFilter}
          jump={jump}
          onJump={onJump}
          refreshes={refreshes}
          activityKey={activityKey}
          onRefresh={onShipped}
          onReview={onReview}
          onPickRange={pickRange}
          onPickLayout={pickLayout}
          onOpenDiff={open}
          onCloseDiff={closeDiff}
          onDismissReview={onDismissReview}
          onFixFinding={onFixFinding}
          onReverted={onReverted}
          onDeployed={onDeployed}
        />
      )}
    </>
  );
}

/** The Editor side panel: branch header, diffs, review panel, file editor, terminal, and git actions.
 * Kept as a dedicated memoized component with direct JSX children so React Compiler isolates
 * independent slots (like CodeShip) from unrelated busy-state flips. */
function CodeEditorSection({
  hidden,
  shown,
  repo,
  sync,
  busy,
  agentBusy,
  note,
  range,
  ranged,
  rangeError,
  listed,
  diff,
  layout,
  review,
  reviewFilter,
  onReviewFilter,
  jump,
  onJump,
  refreshes,
  activityKey,
  onRefresh,
  onReview,
  onPickRange,
  onPickLayout,
  onOpenDiff,
  onCloseDiff,
  onDismissReview,
  onFixFinding,
  onReverted,
  onDeployed,
}: {
  hidden: boolean;
  shown: boolean;
  repo: CodeRepo | null;
  sync: string;
  busy: boolean;
  agentBusy: boolean;
  note: ReturnType<typeof useNote>["note"];
  range: DiffRange;
  ranged: CodeRangeChanges | { error: string } | null;
  rangeError: string | null;
  listed: { files: CodeChanged[]; more: boolean } | null;
  diff: CodeDiff | null;
  layout: DiffLayout;
  review: ReviewOutput | null;
  reviewFilter: ReviewSeverity | "all";
  onReviewFilter: (next: ReviewSeverity | "all") => void;
  jump: { path: string; line: number; n: number } | null;
  onJump: (file: string, line: number) => void;
  refreshes: number;
  activityKey: number;
  onRefresh: () => void;
  onReview: (range: DiffRange) => void;
  onPickRange: (which: DiffRange) => void;
  onPickLayout: (next: DiffLayout) => void;
  onOpenDiff: (path: string) => void;
  onCloseDiff: () => void;
  onDismissReview: () => void;
  onFixFinding: (item: ReviewFinding) => void;
  onReverted: () => void;
  onDeployed: () => void;
}) {
  "use memo";
  return (
    <div className="code-editor-section" hidden={hidden}>
      <header className="code-head">
        <div>
          {repo?.isRepo && (
            <div className="code-branch-line">
              {repo.branch ? `On ${repo.branch}` : "Detached HEAD"}
              {repo.upstream ? ` → ${repo.upstream}` : ""}
              {sync}
            </div>
          )}
        </div>
        <div className="card-buttons">
          <button type="button" className="quiet" onClick={onRefresh} disabled={busy}>
            {busy ? "Refreshing…" : "Refresh"}
          </button>
          {repo?.isRepo && (listed?.files.length ?? 0) > 0 && (
            <button type="button" className="quiet" disabled={agentBusy} onClick={() => onReview(range)}>
              Ask the agent to review
            </button>
          )}
        </div>
      </header>
      <StatusLine note={note} />
      {repo === null && note && (
        <div className="card-buttons">
          <button type="button" className="cta" onClick={onRefresh} disabled={busy}>
            {busy ? "Retrying…" : "Try again"}
          </button>
        </div>
      )}
      {repo === null && !note && <p className="empty">Loading the workspace…</p>}
      {repo && !repo.isRepo && <p className="empty">{CODE_NOT_REPO}</p>}
      {repo?.isRepo && (
        <div className="card-buttons code-diff-bar">
          <div className="code-seg" role="group" aria-label="Changes to show">
            {DIFF_RANGES.map((r) => (
              <button key={r.id} type="button" className="quiet" aria-pressed={range === r.id} onClick={() => onPickRange(r.id)}>
                {r.label}
              </button>
            ))}
          </div>
          {diff !== null && listed && listed.files.length > 0 && (
            <>
              <div className="code-seg" role="group" aria-label="Diff layout">
                <button type="button" className="quiet" aria-pressed={layout === "unified"} onClick={() => onPickLayout("unified")}>
                  Unified
                </button>
                <button type="button" className="quiet" aria-pressed={layout === "split"} onClick={() => onPickLayout("split")}>
                  Split
                </button>
              </div>
              <button type="button" className="quiet" onClick={() => onJump(diff.path, 1)}>
                Open in Editor
              </button>
              <button type="button" className="quiet" onClick={onCloseDiff}>
                Close diff
              </button>
            </>
          )}
          {range === "branch" && ranged && "base" in ranged && ranged.base && (
            <span className="note">Against {ranged.base}</span>
          )}
        </div>
      )}
      {repo?.isRepo && listed === null && range !== "uncommitted" && !rangeError && (
        <p className="empty">Reading the changes…</p>
      )}
      {repo?.isRepo && rangeError && <p className="empty">{rangeError}</p>}
      {repo?.isRepo && listed?.files.length === 0 && <p className="empty">{RANGE_EMPTY[range]}</p>}
      {repo?.isRepo && listed && listed.files.length > 0 && (
        <div className={diff ? "code-split" : "code-split code-split-single"}>
          <ul className="rows code-changed" aria-label="Changed files">
            {listed.files.map((f) => (
              <li key={f.path}>
                <button
                  type="button"
                  className={`code-file quiet ${f.status}`}
                  aria-pressed={diff?.path === f.path}
                  onClick={() => void onOpenDiff(f.path)}
                >
                  <span className="code-status">{f.status}</span> {f.path}
                  {f.staged && <span className="note"> (staged)</span>}
                </button>
              </li>
            ))}
            {listed.more && <li className="note">More files changed than this list shows.</li>}
          </ul>
          {diff && <DiffView diff={diff} layout={layout} />}
        </div>
      )}
      {review && (
        <CodeReviewPanel
          output={review}
          filter={reviewFilter}
          onFilter={onReviewFilter}
          onJump={onJump}
          onDismiss={onDismissReview}
          onFix={onFixFinding}
          agentBusy={agentBusy}
        />
      )}
      {repo !== null &&
        (inShell() ? (
          <Suspense fallback={<p className="note">Loading the editor and terminal…</p>}>
            <CodeEditor refresh={refreshes} jump={jump} active={shown} />
            <CodeTerminal visible={shown} />
          </Suspense>
        ) : (
          <p className="note">{CODE_DESKTOP_ONLY}</p>
        ))}
      {repo?.isRepo && <CodeShip refreshKey={activityKey} onShipped={onRefresh} />}
      {repo?.isRepo && <CodeRevert refreshKey={activityKey} onReverted={onReverted} />}
      {repo?.isRepo && <CodeDeploy shown={shown} projectKey={repo.workspace} onDeployed={onDeployed} />}
    </div>
  );
}
