import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { errorText } from "../../errorText";
import {
  approveHalot,
  discardHalot,
  HALOT_ACCEPT,
  halotPrinters,
  halotStatus,
  nativeHalotPicker,
  onHalotProgress,
  pickHalotFile,
  prepareHalot,
  selectHalotFile,
  setHalotCredential,
  type HalotAction,
  type HalotCard,
  type HalotFile,
  type HalotPrinter,
  type HalotPrinterList,
  type HalotProgress,
  type HalotStatus,
} from "./halotApi";
import "./HalotTab.css";

const POLL_MS = 5_000;

function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function etaText(seconds: number): string {
  const minutes = Math.ceil(seconds / 60);
  return minutes >= 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${minutes}m`;
}

function title(card: HalotCard): string {
  switch (card.action) {
    case "upload":
      return `Upload ${card.file ?? "file"} to ${card.printer}?`;
    case "upload_and_start":
      return `Upload and start ${card.file ?? "file"} on ${card.printer}?`;
    case "start":
      return `Start ${card.file ?? "file"} on ${card.printer}?`;
    case "pause":
      return `Pause the print on ${card.printer}?`;
    case "stop":
      return `Stop the print on ${card.printer}?`;
    default: {
      const exhaustive: never = card.action;
      return exhaustive;
    }
  }
}

function confirmLabel(action: HalotAction): string {
  switch (action) {
    case "upload":
      return "Confirm upload";
    case "upload_and_start":
      return "Confirm upload and start";
    case "start":
      return "Confirm start";
    case "pause":
      return "Confirm pause";
    case "stop":
      return "Confirm stop";
    default: {
      const exhaustive: never = action;
      return exhaustive;
    }
  }
}

function isPhysicalPrint(action: HalotAction): boolean {
  return action === "upload" || action === "upload_and_start" || action === "start";
}

function hidden(): boolean {
  return document.hidden || document.visibilityState === "hidden";
}

function HalotWorkspace({
  printer,
  onLocked,
}: {
  printer: HalotPrinter;
  onLocked: (locked: boolean) => void;
}) {
  const [status, setStatus] = useState<HalotStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [file, setFile] = useState<HalotFile | null>(null);
  const [card, setCard] = useState<HalotCard | null>(null);
  const [vat, setVat] = useState(false);
  const [overwrite, setOverwrite] = useState(false);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<HalotProgress | null>(null);
  const [secret, setSecret] = useState("");
  const busy = useRef(false);
  const mounted = useRef(true);
  const cardId = useRef<string | null>(null);
  const sequence = useRef(0);
  const input = useRef<HTMLInputElement>(null);

  const refresh = useCallback(async () => {
    const current = ++sequence.current;
    try {
      const next = await halotStatus(printer.id);
      if (!mounted.current || current !== sequence.current) return;
      setStatus(next);
      setStatusError(null);
      setProgress(next.upload);
    } catch (err) {
      if (!mounted.current || current !== sequence.current) return;
      setStatusError(errorText(err));
    }
  }, [printer.id]);

  useEffect(() => {
    mounted.current = true;
    let stop: (() => void) | undefined;
    onHalotProgress((update) => {
      if (mounted.current && update.address === printer.address) {
        setProgress(update);
      }
    }).then(
      (unlisten) => {
        if (mounted.current) stop = unlisten;
        else unlisten();
      },
      () => undefined,
    );
    return () => {
      mounted.current = false;
      stop?.();
      if (cardId.current) {
        void discardHalot(cardId.current).catch(() => undefined);
        cardId.current = null;
      }
    };
  }, [printer.address]);

  useEffect(() => {
    let live = true;
    let inFlight = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function poll() {
      if (!live || inFlight || hidden()) return;
      inFlight = true;
      await refresh();
      inFlight = false;
      if (live && !hidden()) timer = setTimeout(() => void poll(), POLL_MS);
    }

    function visibility() {
      if (timer !== undefined) clearTimeout(timer);
      if (!hidden()) void poll();
    }

    void poll();
    document.addEventListener("visibilitychange", visibility);
    return () => {
      live = false;
      if (timer !== undefined) clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, [refresh]);

  const locked = working || card !== null || status?.busy === true;
  useEffect(() => {
    onLocked(locked);
    return () => onLocked(false);
  }, [locked, onLocked]);

  async function run(work: () => Promise<void>) {
    if (busy.current) return;
    busy.current = true;
    setWorking(true);
    setError(null);
    try {
      await work();
    } catch (err) {
      if (mounted.current) setError(errorText(err));
    } finally {
      busy.current = false;
      if (mounted.current) setWorking(false);
    }
  }

  function choose(selected?: File) {
    void run(async () => {
      const picked = selected ? await selectHalotFile(selected) : await pickHalotFile();
      if (picked && mounted.current) setFile(picked);
    });
  }

  function review(action: HalotAction) {
    void run(async () => {
      const uploads = action === "upload" || action === "upload_and_start";
      const next = await prepareHalot(printer.id, action, uploads ? file?.id : undefined);
      if (!mounted.current) {
        void discardHalot(next.id).catch(() => undefined);
        return;
      }
      cardId.current = next.id;
      setVat(false);
      setOverwrite(false);
      setCard(next);
    });
  }

  function closeCard() {
    if (busy.current || !card) return;
    cardId.current = null;
    setCard(null);
    void discardHalot(card.id).catch(() => undefined);
  }

  function approve() {
    if (!card || busy.current) return;
    const approved = card;
    if (isPhysicalPrint(approved.action) && !vat) return;
    if (approved.warning && !overwrite) return;
    cardId.current = null;
    setCard(null);
    void run(async () => {
      sequence.current += 1;
      if (approved.action === "upload" || approved.action === "upload_and_start") {
        setProgress(null);
      }
      try {
        const result = await approveHalot(approved.id, {
          vatFilmPlate: vat,
          overwrite,
        });
        if (mounted.current) {
          setStatus((prev) => (prev ? { ...prev, result } : prev));
        }
      } finally {
        if (mounted.current) await refresh();
      }
    });
  }

  function unlock(event: FormEvent) {
    event.preventDefault();
    const value = secret;
    setSecret("");
    void run(async () => {
      await setHalotCredential(printer.id, value);
      await refresh();
    });
  }

  const available = status !== null && !statusError && !status.error;
  const blocked = locked || !available;
  const percent =
    progress && progress.total > 0
      ? Math.min(100, Math.floor((progress.sent / progress.total) * 100))
      : 0;
  const needsCredential =
    status?.error?.toLowerCase().includes("access token") === true;
  const native = nativeHalotPicker();

  return (
    <div className="halot-workspace">
      <section className="halot-panel" aria-label={`${printer.name} status`}>
        <div className="halot-row halot-between">
          <h3>{printer.name}</h3>
          <button type="button" className="quiet" disabled={working} onClick={() => void refresh()}>
            Refresh status
          </button>
        </div>
        <p className="halot-muted">
          {printer.model ? `${printer.model} · ` : ""}
          {printer.address}
        </p>
        {statusError && (
          <p className="halot-warning" role="alert">
            {statusError}
          </p>
        )}
        {status?.error && (
          <p className="halot-warning" role="alert">
            {status.error}
          </p>
        )}
        {!status && !statusError && <p role="status">Reading printer status…</p>}
        {status && !status.error && (
          <>
            <dl className="halot-details">
              <div>
                <dt>Status</dt>
                <dd>{status.stateLabel}</dd>
              </div>
              <div>
                <dt>Current file</dt>
                <dd>{status.file ?? "None reported"}</dd>
              </div>
              {status.layer !== null && (
                <div>
                  <dt>Layer</dt>
                  <dd>
                    {status.layer}
                    {status.layers !== null ? ` / ${status.layers}` : ""}
                  </dd>
                </div>
              )}
              {status.etaSecs !== null && (
                <div>
                  <dt>Time left</dt>
                  <dd>{etaText(status.etaSecs)}</dd>
                </div>
              )}
            </dl>
            {status.progressPct !== null && (
              <progress
                aria-label="Print progress"
                max={100}
                value={Math.max(0, Math.min(100, status.progressPct))}
              />
            )}
          </>
        )}
        {needsCredential && (
          <form className="halot-row" onSubmit={unlock}>
            <label className="halot-field">
              Printer password or access token
              <input
                type="password"
                autoComplete="off"
                required
                value={secret}
                onChange={(e) => setSecret(e.target.value)}
              />
            </label>
            <button type="submit" disabled={locked || !secret.trim()}>
              Connect
            </button>
            <p className="halot-muted">Kept until the app closes.</p>
          </form>
        )}
        <div className="halot-row">
          <button
            type="button"
            disabled={blocked || !status?.canPause}
            onClick={() => review("pause")}
          >
            Pause
          </button>
          <button
            type="button"
            disabled={blocked || !status?.canStop}
            onClick={() => review("stop")}
          >
            Stop
          </button>
        </div>
      </section>

      <section className="halot-panel" aria-label="Resin file">
        <h3>Resin file</h3>
        <div className="halot-row">
          {native ? (
            <button type="button" disabled={locked} onClick={() => choose()}>
              Choose resin file
            </button>
          ) : (
            <>
              <input
                ref={input}
                type="file"
                accept={HALOT_ACCEPT}
                aria-label="Choose resin file"
                hidden
                disabled={locked}
                onChange={(e) => {
                  const selected = e.target.files?.[0];
                  e.target.value = "";
                  if (selected) choose(selected);
                }}
              />
              <button type="button" disabled={locked} onClick={() => input.current?.click()}>
                Choose resin file
              </button>
            </>
          )}
          <span>{file ? `${file.name} · ${sizeText(file.size)}` : "No file selected"}</span>
        </div>
        <p className="halot-muted">
          Sliced .cxdlp, .cxdlpv4 or .ctb files. Use a file sliced for this printer.
        </p>
        <div className="halot-row">
          <button
            type="button"
            disabled={blocked || !file || !status?.canUpload}
            onClick={() => review("upload")}
          >
            Upload
          </button>
          <button
            type="button"
            disabled={blocked || !file || !status?.canUpload}
            onClick={() => review("upload_and_start")}
          >
            Upload and start
          </button>
        </div>
        {progress && (
          <div className="halot-progress">
            <progress
              aria-label="Upload progress"
              max={Math.max(1, progress.total)}
              value={progress.sent}
            />
            <span>
              {progress.file}: {sizeText(progress.sent)} of {sizeText(progress.total)} ({percent}%)
            </span>
          </div>
        )}
        {status?.uploaded && (
          <div className="halot-row">
            <span>On the printer: {status.uploaded}</span>
            <button
              type="button"
              disabled={blocked || !status.canUpload}
              onClick={() => review("start")}
            >
              Start uploaded file
            </button>
          </div>
        )}
      </section>

      {card && (
        <section className="halot-panel halot-approval" aria-label="Confirm Halot action">
          <h3>{title(card)}</h3>
          <p className="halot-muted">
            Printer: {card.printer} ({card.address})
          </p>
          <ul>
            {card.checks
              .filter((check) => check.what !== "Vat")
              .map((check, index) => (
                <li key={`${check.what}-${index}`}>
                  <strong>{check.what}:</strong> {check.detail}
                </li>
              ))}
          </ul>
          {card.action === "stop" && <p>Stopping ends this print. It can't be resumed.</p>}
          {card.warning && (
            <>
              <p className="halot-warning">{card.warning}</p>
              <label className="halot-check">
                <input
                  type="checkbox"
                  checked={overwrite}
                  onChange={(e) => setOverwrite(e.target.checked)}
                />
                I understand that this upload may delete or replace files on the printer.
              </label>
            </>
          )}
          {isPhysicalPrint(card.action) && (
            <label className="halot-check">
              <input type="checkbox" checked={vat} onChange={(e) => setVat(e.target.checked)} />
              The vat has resin, the film is intact, and the last print is off the plate.
            </label>
          )}
          <div className="halot-row">
            <button
              type="button"
              disabled={
                working ||
                (isPhysicalPrint(card.action) && !vat) ||
                (card.warning !== null && !overwrite)
              }
              onClick={approve}
            >
              {confirmLabel(card.action)}
            </button>
            <button type="button" className="quiet" disabled={working} onClick={closeCard}>
              Cancel
            </button>
          </div>
        </section>
      )}

      {working && (
        <p role="status" className="halot-muted">
          Working…
        </p>
      )}
      {error && (
        <p className="halot-warning" role="alert">
          {error}
        </p>
      )}
      {status?.result && (
        <p
          className={status.result.ok ? undefined : "halot-warning"}
          role={status.result.ok ? "status" : "alert"}
        >
          {status.result.message}
          {!status.result.ok && " Check the printer before starting another action."}
        </p>
      )}
    </div>
  );
}

export function HalotTab() {
  const [list, setList] = useState<HalotPrinterList | null>(null);
  const [selected, setSelected] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [locked, setLocked] = useState(false);
  const mounted = useRef(true);
  const loadingRef = useRef(false);

  const load = useCallback(async (scan: boolean) => {
    if (loadingRef.current) return;
    loadingRef.current = true;
    try {
      const next = await halotPrinters(scan);
      if (!mounted.current) return;
      setList(next);
      setError(null);
      setSelected((prev) =>
        next.printers.some((p) => p.id === prev) ? prev : (next.printers[0]?.id ?? ""),
      );
    } catch (err) {
      if (mounted.current) setError(errorText(err));
    } finally {
      loadingRef.current = false;
      if (mounted.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    queueMicrotask(() => {
      if (mounted.current) void load(false);
    });
    return () => {
      mounted.current = false;
    };
  }, [load]);

  function reload(scan: boolean) {
    if (loadingRef.current) return;
    setLoading(true);
    void load(scan);
  }

  const printer = list?.printers.find((p) => p.id === selected);

  return (
    <div className="halot-tab">
      <div className="halot-row halot-between">
        {list && list.printers.length > 0 ? (
          <label className="halot-field">
            Halot printer
            <select
              value={selected}
              disabled={locked || loading}
              onChange={(e) => setSelected(e.target.value)}
            >
              {list.printers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name} ({p.address}){p.saved ? "" : " · discovered"}
                </option>
              ))}
            </select>
          </label>
        ) : (
          <h3>Halot resin printers</h3>
        )}
        <div className="halot-row">
          <button type="button" disabled={locked || loading} onClick={() => reload(true)}>
            Find Halot printers
          </button>
          <button
            type="button"
            className="quiet"
            disabled={locked || loading}
            onClick={() => reload(false)}
          >
            Refresh printers
          </button>
        </div>
      </div>
      {loading && <p role="status">Looking for Halot printers…</p>}
      {error && (
        <p className="halot-warning" role="alert">
          {error}
        </p>
      )}
      {!loading && list && list.printers.length === 0 && (
        <p>
          No Halot resin printer found. Find printers on this network, or add one by its IP address
          in Printers &amp; CFS.
        </p>
      )}
      {list && list.unreachable > 0 && (
        <p className="halot-muted">
          {list.unreachable === 1
            ? "1 saved printer didn't respond."
            : `${list.unreachable} saved printers didn't respond.`}
        </p>
      )}
      {printer && (
        <HalotWorkspace
          key={`${printer.id}:${printer.address}`}
          printer={printer}
          onLocked={setLocked}
        />
      )}
    </div>
  );
}
