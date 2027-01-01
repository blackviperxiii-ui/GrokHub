import { useCallback, useEffect, useRef, useState } from "react";
import {
  getShellUpdatePhase,
  getUpdatesPage,
  installShellUpdate,
  onShellUpdateProgress,
  restartShellUpdate,
  runUpdateOffer,
  type ShellUpdatePhase,
  type UpdateGroup,
  type UpdateItem,
  type UpdateOffer,
  type UpdatesPage,
} from "./api";
import { RESTART } from "./features/shell-update/phase";
import { FluidGrid, PageShell } from "./LayoutPrimitives";
import { PageHead, StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

/** Offers that change what's installed: the page reads again after them. */
const RE_READ = new Set<UpdateOffer>(["updateSystem", "updateApps", "updateDrivers", "rollBackDrivers"]);

/** How many of a group's items show before the expand toggle. */
export const SHOWN = 6;

/** "linux 6.10.1 → 6.10.2", or just the name when the source gives no versions. */
export function itemLine(item: UpdateItem): string {
  if (item.from && item.to) return `${item.name} ${item.from} → ${item.to}`;
  if (item.to) return `${item.name} ${item.to}`;
  return item.name;
}

function ownAppLabel(phase: ShellUpdatePhase, offerLabel: string, busy: boolean): string {
  switch (phase.kind) {
    case "idle":
      return busy ? "Downloading…" : offerLabel;
    case "downloading":
      return "Downloading…";
    case "ready":
      if (busy) return "Restarting…";
      return phase.note ? "Install now" : RESTART;
    case "failed":
      return busy ? "Downloading…" : "Retry download";
    default: {
      const _exhaustive: never = phase;
      return _exhaustive;
    }
  }
}

/** Home's Updates & Drivers page: what waits to update on this PC, one group
 * per kind, one offer each. Nothing runs until a tap. */
export function UpdatesDrivers() {
  const [page, setPage] = useState<UpdatesPage | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [phase, setPhase] = useState<ShellUpdatePhase>({ kind: "idle" });
  const [expanded, setExpanded] = useState<Partial<Record<UpdateGroup["kind"], boolean>>>({});
  const { note, ok, fail, clear } = useNote();
  const readSeq = useRef(0);

  const read = useCallback(
    (clearNote = false) => {
      const seq = ++readSeq.current;
      setPage(null);
      setLoading(true);
      if (clearNote) clear();
      getUpdatesPage().then(
        (next) => {
          if (seq !== readSeq.current) return;
          setPage(next);
          setLoading(false);
        },
        (err) => {
          if (seq !== readSeq.current) return;
          fail(err);
          setLoading(false);
        },
      );
    },
    [fail, clear],
  );

  useEffect(() => {
    let live = true;
    const seq = ++readSeq.current;
    getUpdatesPage().then(
      (next) => {
        if (seq !== readSeq.current) return;
        setPage(next);
        setLoading(false);
      },
      (err) => {
        if (seq !== readSeq.current) return;
        fail(err);
        setLoading(false);
      },
    );
    getShellUpdatePhase().then(
      (next) => {
        if (live) setPhase(next);
      },
      () => {},
    );
    const offProgress = onShellUpdateProgress((next) => {
      if (live) setPhase(next);
    });
    return () => {
      live = false;
      readSeq.current += 1;
      void offProgress.then((stop) => stop());
    };
  }, [fail]);

  async function take(group: UpdateGroup) {
    const offer = group.offer;
    if (!offer || offer.held) return;
    setBusy(group.kind);
    try {
      if (offer.offer === "updateThisApp") {
        if (phase.kind === "ready") {
          await restartShellUpdate();
        } else {
          // Downloads in the background; Restart is a separate tap on this page.
          await installShellUpdate();
          ok("Downloading in the background. Chat stays free — Restart when it's ready.");
        }
      } else {
        ok(await runUpdateOffer(offer.offer));
        if (RE_READ.has(offer.offer)) read();
      }
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  return (
    <PageShell className="updates-page" aria-label="Updates & Drivers">
      <PageHead title="Updates & Drivers" />
      <div className="card updates-summary">
        <div>
          <div className="card-title">
            {page?.headline ?? (loading ? "Checking what's waiting…" : "Couldn't check for updates.")}
          </div>
          {page?.driver && <div className="card-status">{page.driver}</div>}
        </div>
        <div className="card-buttons">
          <button type="button" className="quiet" onClick={() => read(true)} disabled={loading || busy !== null}>
            Check again
          </button>
        </div>
      </div>
      <StatusLine note={note} />
      {loading && (
        <FluidGrid className="rows" aria-hidden="true">
          {[0, 1, 2, 3].map((n) => (
            <div key={n} className="wb-skel-card">
              <div className="wb-skel wb-skel--title" />
              <div className="wb-skel" />
              <div className="wb-skel wb-skel--short" />
            </div>
          ))}
        </FluidGrid>
      )}
      {page && page.groups.length > 0 && (
        <FluidGrid className="rows">
          {page.groups.map((g) => {
            const own = g.offer?.offer === "updateThisApp";
            const open = expanded[g.kind] === true;
            const shown = open ? g.items : g.items.slice(0, SHOWN);
            const downloading = own && (phase.kind === "downloading" || (busy === g.kind && phase.kind !== "ready"));
            return (
              <div className="card" key={g.kind} aria-label={g.title}>
                <div className="card-title">{g.title}</div>
                <div className="card-status">{g.line}</div>
                {g.items.length > 0 && (
                  <ul className="card-list">
                    {shown.map((item) => (
                      <li key={item.name}>{itemLine(item)}</li>
                    ))}
                  </ul>
                )}
                {g.items.length > SHOWN && (
                  <div className="card-buttons">
                    <button
                      type="button"
                      className="quiet"
                      onClick={() => setExpanded((prev) => ({ ...prev, [g.kind]: !open }))}
                    >
                      {open ? "Show fewer" : `Show all ${g.items.length}`}
                    </button>
                  </div>
                )}
                {g.offer && (
                  <div className="updates-foot">
                    {g.offer.held && <span className="card-status">{g.offer.held}</span>}
                    {own && phase.kind === "ready" && phase.note && (
                      <span className="card-status">{phase.note}</span>
                    )}
                    {own && phase.kind === "failed" && <span className="card-status">{phase.note}</span>}
                    <div className="card-buttons">
                      <button
                        type="button"
                        className="cta"
                        disabled={busy !== null || g.offer.held !== null || downloading}
                        onClick={() => void take(g)}
                      >
                        {own
                          ? ownAppLabel(phase, g.offer.label, busy === g.kind)
                          : busy === g.kind
                            ? "Working…"
                            : g.offer.label}
                      </button>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </FluidGrid>
      )}
    </PageShell>
  );
}
