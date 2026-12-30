import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { errorText } from "../../errorText";
import { setPrintLabResin } from "./contextView";
import {
  approveHalot,
  convertResinFile,
  discardHalot,
  extractResinLayers,
  HALOT_ACCEPT,
  halotPrinters,
  halotStatus,
  inspectResinFile,
  nativeHalotPicker,
  onHalotProgress,
  pickHalotFile,
  prepareHalot,
  RESIN_FORMATS,
  resinLayerImage,
  selectHalotFile,
  setHalotCredential,
  type HalotAction,
  type HalotCard,
  type HalotConfirmation,
  type HalotFile,
  type HalotPrinter,
  type HalotPrinterList,
  type HalotProgress,
  type HalotStatus,
  type ResinFormat,
  type ResinInspectionView,
  type ResinLayerImage,
  type ResinLayersView,
} from "./halotApi";
import { nextPollMs } from "./pollBackoff";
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

/** The actions that wait for a second click: they start or end a physical print. */
type ConfirmedAction = Exclude<HalotAction, "upload" | "pause">;
type ConfirmCard = HalotCard & { action: ConfirmedAction };

function needsConfirm(card: HalotCard): card is ConfirmCard {
  return card.action !== "upload" && card.action !== "pause";
}

function title(card: ConfirmCard): string {
  switch (card.action) {
    case "upload_and_start":
      return `Upload and start ${card.file ?? "file"} on ${card.printer}?`;
    case "start":
      return `Start ${card.file ?? "file"} on ${card.printer}?`;
    case "stop":
      return `Stop the print on ${card.printer}?`;
    default: {
      const exhaustive: never = card.action;
      return exhaustive;
    }
  }
}

function confirmLabel(action: ConfirmedAction): string {
  switch (action) {
    case "upload_and_start":
      return "Confirm upload and start";
    case "start":
      return "Confirm start";
    case "stop":
      return "Confirm stop";
    default: {
      const exhaustive: never = action;
      return exhaustive;
    }
  }
}

function startsPrint(action: ConfirmedAction): boolean {
  return action === "upload_and_start" || action === "start";
}

function hidden(): boolean {
  return document.hidden || document.visibilityState === "hidden";
}

function fileExt(name: string): ResinFormat | null {
  const lower = name.toLowerCase();
  if (lower.endsWith(".cxdlpv4")) return "cxdlpv4";
  if (lower.endsWith(".cxdlp")) return "cxdlp";
  if (lower.endsWith(".ctb")) return "ctb";
  return null;
}

function defaultConvertTarget(name: string): ResinFormat {
  const current = fileExt(name);
  if (current === "ctb") return "cxdlpv4";
  if (current === "cxdlpv4") return "ctb";
  return "cxdlpv4";
}

function formatDuration(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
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
  const [card, setCard] = useState<ConfirmCard | null>(null);
  const [vat, setVat] = useState(false);
  const [overwrite, setOverwrite] = useState(false);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<HalotProgress | null>(null);
  const [secret, setSecret] = useState("");
  const [inspection, setInspection] = useState<ResinInspectionView | null>(null);
  const [layers, setLayers] = useState<ResinLayersView | null>(null);
  const [layerIndex, setLayerIndex] = useState(0);
  const [layerImage, setLayerImage] = useState<ResinLayerImage | null>(null);
  const [layerLoading, setLayerLoading] = useState(false);
  const [layerError, setLayerError] = useState<string | null>(null);
  const [convertTarget, setConvertTarget] = useState<ResinFormat>("cxdlpv4");
  const [convertNotice, setConvertNotice] = useState<string | null>(null);
  const busy = useRef(false);
  const mounted = useRef(true);
  const cardId = useRef<string | null>(null);
  const sequence = useRef(0);
  const layerSeq = useRef(0);
  const input = useRef<HTMLInputElement>(null);

  const resetResinState = useCallback(() => {
    layerSeq.current += 1;
    setInspection(null);
    setLayers(null);
    setLayerIndex(0);
    setLayerImage(null);
    setLayerLoading(false);
    setLayerError(null);
  }, []);

  useEffect(() => {
    setPrintLabResin(file?.id ?? null);
    return () => setPrintLabResin(null);
  }, [file]);

  /** Checks in a row that the printer didn't answer. */
  const silent = useRef(0);
  const pollNow = useRef<(() => void) | null>(null);
  const refresh = useCallback(async () => {
    const current = ++sequence.current;
    try {
      const next = await halotStatus(printer.id);
      if (!mounted.current || current !== sequence.current) return;
      setStatus(next);
      setStatusError(null);
      setProgress(next.upload);
      silent.current = next.state === null ? silent.current + 1 : 0;
    } catch (err) {
      if (!mounted.current || current !== sequence.current) return;
      silent.current += 1;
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
      // Hiding the page runs this too, and its state stays: take the card down with it.
      if (cardId.current) {
        void discardHalot(cardId.current).catch(() => undefined);
        cardId.current = null;
        setCard(null);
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
      if (live && !hidden()) timer = setTimeout(() => void poll(), nextPollMs(POLL_MS, silent.current));
    }

    function visibility() {
      if (timer !== undefined) clearTimeout(timer);
      silent.current = 0;
      if (!hidden()) void poll();
    }

    silent.current = 0;
    pollNow.current = visibility;
    void poll();
    document.addEventListener("visibilitychange", visibility);
    return () => {
      live = false;
      pollNow.current = null;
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
      setError(errorText(err));
    } finally {
      busy.current = false;
      setWorking(false);
    }
  }

  function applySelectedFile(picked: HalotFile, notice: string | null = null) {
    setFile(picked);
    resetResinState();
    setConvertTarget(defaultConvertTarget(picked.name));
    setConvertNotice(notice);
  }

  function choose(selected?: File) {
    void run(async () => {
      const picked = selected ? await selectHalotFile(selected) : await pickHalotFile();
      if (picked && mounted.current) applySelectedFile(picked);
    });
  }

  const showLayer = useCallback(async (fileId: string, nextIndex: number) => {
    const seq = ++layerSeq.current;
    setLayerIndex(nextIndex);
    setLayerLoading(true);
    setLayerError(null);
    try {
      const img = await resinLayerImage(fileId, nextIndex);
      if (seq !== layerSeq.current) return;
      setLayerImage(img);
    } catch (err) {
      if (seq !== layerSeq.current) return;
      setLayerError(errorText(err));
    } finally {
      if (seq === layerSeq.current) {
        setLayerLoading(false);
      }
    }
  }, []);

  function inspectCurrent() {
    if (!file) return;
    const currentFile = file;
    void run(async () => {
      const report = await inspectResinFile(currentFile.id);
      if (!mounted.current) return;
      setInspection(report);
      setLayers((prev) =>
        prev && prev.fileId === currentFile.id
          ? { ...prev, layersWithIssues: report.issues.layersWithIssues }
          : prev,
      );
    });
  }

  function previewCurrentLayers() {
    if (!file) return;
    const currentFile = file;
    void run(async () => {
      const extracted = await extractResinLayers(currentFile.id);
      if (!mounted.current) return;
      setLayers(extracted);
      if (extracted.totalLayers > 0) {
        await showLayer(currentFile.id, 0);
      }
    });
  }

  function convertCurrent() {
    if (!file) return;
    const currentFile = file;
    const target = convertTarget;
    void run(async () => {
      const converted = await convertResinFile(currentFile.id, target);
      if (!mounted.current) return;
      applySelectedFile(converted.file, `Converted to ${converted.file.name}.`);
    });
  }

  function jumpToNextIssueLayer() {
    if (!file || !layers || layers.layersWithIssues.length === 0) return;
    const currentOneBased = layerIndex + 1;
    const candidate =
      layers.layersWithIssues.find((n) => n > currentOneBased) ?? layers.layersWithIssues[0];
    const targetIndex = Math.max(0, Math.min(layers.totalLayers - 1, candidate - 1));
    void showLayer(file.id, targetIndex);
  }

  function review(action: HalotAction) {
    void run(async () => {
      const uploads = action === "upload" || action === "upload_and_start";
      const next = await prepareHalot(printer.id, action, uploads ? file?.id : undefined);
      if (!needsConfirm(next)) {
        if (uploads) setProgress(null);
        await submit(next, { vatFilmPlate: false, overwrite: false });
        return;
      }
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

  async function submit(sent: HalotCard, confirmation: HalotConfirmation) {
    sequence.current += 1;
    try {
      const result = await approveHalot(sent.id, confirmation);
      setStatus((prev) => (prev ? { ...prev, result } : prev));
    } finally {
      await refresh();
    }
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
    if (startsPrint(approved.action) && !vat) return;
    if (approved.warning && !overwrite) return;
    cardId.current = null;
    setCard(null);
    if (approved.action === "upload_and_start") setProgress(null);
    void run(() => submit(approved, { vatFilmPlate: vat, overwrite }));
  }

  function unlock(event: FormEvent) {
    event.preventDefault();
    const value = secret;
    setSecret("");
    void run(async () => {
      await setHalotCredential(printer.id, value);
      silent.current = 0;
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
        <div className="halot-row halot-between halot-panel-head">
          <h3>{printer.name}</h3>
          <button type="button" className="quiet" disabled={working} onClick={() => pollNow.current?.()}>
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
        {!status && !statusError && <p className="halot-loading" role="status">Reading printer status…</p>}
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
        <div className="halot-row halot-between halot-panel-head">
          <h3>Resin file</h3>
        </div>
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
        <p className="halot-muted">
          An upload can replace files on the printer. A Halot One (CL-60) deletes the resin files already in
          its transfer folder.
        </p>
        {file && (
          <div className="halot-row halot-uvtools-bar">
            <button type="button" className="quiet" disabled={working} onClick={inspectCurrent}>
              Inspect file
            </button>
            <button
              type="button"
              className="quiet"
              disabled={working}
              onClick={previewCurrentLayers}
            >
              Preview layers
            </button>
            <label className="halot-inline-field">
              <span>Convert to</span>
              <select
                aria-label="Convert format"
                value={convertTarget}
                disabled={working}
                onChange={(e) => setConvertTarget(e.target.value as ResinFormat)}
              >
                {RESIN_FORMATS.filter((fmt) => fmt !== fileExt(file.name)).map((fmt) => (
                  <option key={fmt} value={fmt}>
                    .{fmt}
                  </option>
                ))}
              </select>
            </label>
            <button type="button" className="quiet" disabled={working} onClick={convertCurrent}>
              Convert
            </button>
          </div>
        )}
        {convertNotice && (
          <p role="status" className="halot-muted">
            {convertNotice}
          </p>
        )}
        {inspection && (
          <section className="halot-subpanel" aria-label="Resin inspection">
            <div className="halot-row halot-between">
              <h4>Resin inspection</h4>
              <span className="halot-muted">UVtoolsCmd</span>
            </div>
            <div className="halot-pill-row">
              <span className={`halot-pill ${inspection.issues.islands > 0 ? "is-warn" : "is-ok"}`}>
                Islands: {inspection.issues.islands}
              </span>
              <span
                className={`halot-pill ${inspection.issues.suctionCups > 0 ? "is-warn" : "is-ok"}`}
              >
                Suction cups: {inspection.issues.suctionCups}
              </span>
              <span
                className={`halot-pill ${inspection.issues.resinTraps > 0 ? "is-warn" : "is-ok"}`}
              >
                Resin traps: {inspection.issues.resinTraps}
              </span>
              {inspection.issues.overhangs > 0 && (
                <span className="halot-pill is-warn">
                  Overhangs: {inspection.issues.overhangs}
                </span>
              )}
            </div>
            <dl className="halot-details halot-tabular">
              {inspection.format && (
                <div>
                  <dt>Format</dt>
                  <dd>{inspection.format}</dd>
                </div>
              )}
              {inspection.properties.layerCount !== null && (
                <div>
                  <dt>Layers</dt>
                  <dd>{inspection.properties.layerCount}</dd>
                </div>
              )}
              {inspection.properties.layerHeightMm !== null && (
                <div>
                  <dt>Layer height</dt>
                  <dd>{inspection.properties.layerHeightMm} mm</dd>
                </div>
              )}
              {inspection.properties.exposureTimeS !== null && (
                <div>
                  <dt>Exposure</dt>
                  <dd>{inspection.properties.exposureTimeS} s</dd>
                </div>
              )}
              {inspection.properties.bottomExposureTimeS !== null && (
                <div>
                  <dt>Bottom exposure</dt>
                  <dd>{inspection.properties.bottomExposureTimeS} s</dd>
                </div>
              )}
              {inspection.properties.resolutionX !== null &&
                inspection.properties.resolutionY !== null && (
                  <div>
                    <dt>Resolution</dt>
                    <dd>
                      {inspection.properties.resolutionX}×{inspection.properties.resolutionY}
                    </dd>
                  </div>
                )}
              {inspection.properties.printTimeS !== null && (
                <div>
                  <dt>Print time</dt>
                  <dd>{formatDuration(inspection.properties.printTimeS)}</dd>
                </div>
              )}
              {inspection.properties.resinVolumeMl !== null && (
                <div>
                  <dt>Resin volume</dt>
                  <dd>{inspection.properties.resinVolumeMl} mL</dd>
                </div>
              )}
              {inspection.properties.machineName && (
                <div>
                  <dt>Machine</dt>
                  <dd>{inspection.properties.machineName}</dd>
                </div>
              )}
            </dl>
            {inspection.issues.items.length > 0 && (
              <ul className="halot-issue-list">
                {inspection.issues.items.slice(0, 20).map((item, idx) => (
                  <li key={`${item.kind}-${item.layer ?? "none"}-${idx}`}>
                    {item.layer !== null && layers && file && (
                      <button
                        type="button"
                        className="quiet halot-layer-jump"
                        onClick={() => {
                          const target = Math.max(
                            0,
                            Math.min(layers.totalLayers - 1, (item.layer ?? 1) - 1),
                          );
                          void showLayer(file.id, target);
                        }}
                      >
                        L{item.layer}
                      </button>
                    )}{" "}
                    <span>{item.summary}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}
        {layers && file && (
          <section className="halot-subpanel" aria-label="Layer preview">
            <div className="halot-row halot-between">
              <h4>Layer preview</h4>
              <span className="halot-muted halot-tabular">
                Layer {layerIndex + 1} / {layers.totalLayers}
              </span>
            </div>
            <div className="halot-layer-frame">
              {layerLoading && (
                <p role="status" className="halot-muted">
                  Loading layer {layerIndex + 1}…
                </p>
              )}
              {layerError && (
                <p role="alert" className="halot-warning">
                  {layerError}
                </p>
              )}
              {!layerLoading && !layerError && layerImage && (
                <img
                  className="halot-layer-img"
                  src={`data:image/png;base64,${layerImage.pngBase64}`}
                  alt={`Layer ${layerIndex + 1} of ${layers.totalLayers}`}
                />
              )}
            </div>
            <div className="halot-scrubber">
              <button
                type="button"
                className="quiet"
                disabled={layerIndex <= 0}
                onClick={() => void showLayer(file.id, Math.max(0, layerIndex - 1))}
              >
                Previous layer
              </button>
              <input
                type="range"
                aria-label="Layer scrubber"
                min={1}
                max={Math.max(1, layers.totalLayers)}
                value={layerIndex + 1}
                onChange={(e) => {
                  const next = Number(e.target.value) - 1;
                  if (Number.isFinite(next)) {
                    void showLayer(file.id, Math.max(0, Math.min(layers.totalLayers - 1, next)));
                  }
                }}
              />
              <button
                type="button"
                className="quiet"
                disabled={layerIndex >= layers.totalLayers - 1}
                onClick={() =>
                  void showLayer(file.id, Math.min(layers.totalLayers - 1, layerIndex + 1))
                }
              >
                Next layer
              </button>
              {layers.layersWithIssues.length > 0 && (
                <button type="button" className="quiet" onClick={jumpToNextIssueLayer}>
                  Next issue layer
                </button>
              )}
            </div>
            {layerImage && layerImage.issues.length > 0 && (
              <ul className="halot-issue-list">
                {layerImage.issues.map((issue, idx) => (
                  <li key={`layer-issue-${idx}`}>{issue.summary}</li>
                ))}
              </ul>
            )}
          </section>
        )}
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
          {startsPrint(card.action) && (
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
                (startsPrint(card.action) && !vat) ||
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
      <div className="halot-row halot-between halot-toolbar">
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
      {loading && <p className="halot-loading" role="status">Looking for Halot printers…</p>}
      {error && (
        <p className="halot-warning" role="alert">
          {error}
        </p>
      )}
      {!loading && list && list.printers.length === 0 && (
        <p className="halot-empty">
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
