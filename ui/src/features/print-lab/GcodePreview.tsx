import { useEffect, useRef, useState } from "react";
import { useGcodePreview } from "@chestnutlabs/gcode-preview-react";
import type { PlateSummary, ToolpathIR } from "@chestnutlabs/toolpath-core";
import { FILAMENT_COLORS, type GapMark, type GcodeAnalysis, type ScalarMode } from "./gcodeAnalysis";
import { previewCamera, projectGapPoint } from "./gapOverlay";
import { allLayers, moveCount, progressAt, scrub, type ScrubAction, type Selection } from "./layerScrubber";
import "./GcodePreview.css";

type ColorBy = "feature" | "filament" | "speed" | ScalarMode;
type RGB = [number, number, number];
interface Loaded {
  analysis: GcodeAnalysis;
  ir: ToolpathIR;
}
type LoadState = { kind: "loading" } | { kind: "error"; message: string } | ({ kind: "ready" } & Loaded);

const COLOR_OPTIONS: { value: ColorBy; label: string }[] = [
  { value: "feature", label: "Feature" },
  { value: "filament", label: "Filament" },
  { value: "speed", label: "Speed" },
  { value: "flow", label: "Flow" },
  { value: "fan", label: "Fan" },
  { value: "temp", label: "Temperature" },
  { value: "layerTime", label: "Layer time" },
];

const FEATURES: [string, string][] = [
  ["Unknown", "#b3b3b3"],
  ["Inner wall", "#f4a261"],
  ["Outer wall", "#e76f51"],
  ["Sparse infill", "#9b5de5"],
  ["Solid infill", "#3a86ff"],
  ["Support", "#2a9d8f"],
  ["Skirt", "#8ac926"],
  ["Brim", "#06d6a0"],
  ["Bridge", "#00bbf9"],
  ["Travel", "#777777"],
  ["Custom", "#adb5bd"],
  ["Prime tower", "#f15bb5"],
  ["Wipe tower", "#ff70a6"],
  ["Raft", "#e9c46a"],
  ["Purge", "#ff4d6d"],
];

const RAMP = ["#3a86ff", "#2ec4b6", "#ffd166", "#ef476f"];
const UNITS: Record<ScalarMode | "speed", string> = {
  speed: "mm/s",
  flow: "mm³/s",
  fan: "%",
  temp: "°C",
  layerTime: "s",
};

function rgb(hex: string): RGB {
  return [
    parseInt(hex.slice(1, 3), 16) / 255,
    parseInt(hex.slice(3, 5), 16) / 255,
    parseInt(hex.slice(5, 7), 16) / 255,
  ];
}

export function formatPrintTime(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function Layer1GapOverlay({
  preview,
  ir,
  marks,
}: {
  preview: ReturnType<typeof useGcodePreview>;
  ir: ToolpathIR;
  marks: GapMark[];
}) {
  const svg = useRef<SVGSVGElement>(null);
  const [view, setView] = useState({ width: 0, height: 0, camera: previewCamera(null) });
  useEffect(() => {
    let live = true;
    let frame = 0;
    const tick = () => {
      if (!live) return;
      const node = svg.current;
      const box = node?.getBoundingClientRect();
      setView({
        width: box?.width || node?.clientWidth || 0,
        height: box?.height || node?.clientHeight || 0,
        camera: previewCamera(preview.raw.renderer()),
      });
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => {
      live = false;
      cancelAnimationFrame(frame);
    };
  }, [preview]);
  const z = ir.layers[0]?.z ?? 0;
  const place = (x: number, y: number) =>
    projectGapPoint({ x, y, z }, { camera: view.camera, bounds: ir.bounds, width: view.width, height: view.height });
  return (
    <svg ref={svg} className="gcode-gap-overlay" viewBox={`0 0 ${Math.max(view.width, 1)} ${Math.max(view.height, 1)}`} aria-hidden="true">
      {marks.map((mark, i) => {
        const a = place(mark.x0, mark.y0);
        const b = place(mark.x1, mark.y1);
        if (!a || !b) return null;
        return mark.kind === "closed"
          ? <circle key={i} cx={a.x} cy={a.y} r="5" fill="#ff4d6d" />
          : <line key={i} x1={a.x} y1={a.y} x2={b.x} y2={b.y} stroke="#ff4d6d" strokeWidth="2" />;
      })}
    </svg>
  );
}

function hasAnalysis(data: unknown): data is { type: "done"; ir: ToolpathIR; analysis: GcodeAnalysis } {
  return typeof data === "object" && data !== null && "type" in data && data.type === "done" && "ir" in data && "analysis" in data;
}

function isColorBy(value: string): value is ColorBy {
  return COLOR_OPTIONS.some((option) => option.value === value);
}

function available(mode: ColorBy, loaded: Loaded): boolean {
  if (mode === "feature") {
    const capability = loaded.ir.header.capabilities.featureRoles;
    return capability !== undefined && capability !== "unavailable";
  }
  if (mode === "filament") return true;
  if (mode === "speed") return loaded.ir.header.capabilities.feedrate !== "unavailable";
  return loaded.analysis.ranges[mode] !== null;
}

/** The printer slot of each tool, by tool number. */
export type ToolSlots = Readonly<Record<number, string>>;

function filamentName(tool: number, material: string, slots?: ToolSlots): string {
  const name = slots?.[tool] ?? `T${tool}`;
  return material ? `${name} · ${material}` : name;
}

function Swatch({ color }: { color: string }) {
  return <span className="gcode-swatch" style={{ backgroundColor: color }} aria-hidden="true" />;
}

function createWorkerBridge() {
  let onLoaded: ((loaded: Loaded) => void) | null = null;
  let captured: Loaded | null = null;
  return {
    clear() {
      captured = null;
    },
    get() {
      return captured;
    },
    onLoaded(callback: ((loaded: Loaded) => void) | null) {
      onLoaded = callback;
    },
    create() {
      const worker = new Worker(new URL("./gcodePreview.worker.ts", import.meta.url), { type: "module" });
      const adapter = {
        postMessage(message: unknown, transfer?: unknown[]) {
          if (transfer && transfer.length > 0) {
            worker.postMessage(message, transfer as Transferable[]);
          } else {
            worker.postMessage(message);
          }
        },
        terminate() {
          worker.terminate();
        },
        onmessage: null as ((event: { data: unknown }) => void) | null,
        onerror: null as ((error: unknown) => void) | null,
      };
      worker.onmessage = (event: MessageEvent<unknown>) => {
        if (hasAnalysis(event.data)) {
          captured = { analysis: event.data.analysis, ir: event.data.ir };
          onLoaded?.(captured);
        }
        adapter.onmessage?.(event);
      };
      worker.onerror = (event) => adapter.onerror?.(event);
      return adapter;
    },
  };
}

interface ViewerProps {
  file: File;
  plate: number;
  renderer: "3d" | "2d";
  colorBy: ColorBy;
  onColorBy: (mode: ColorBy) => void;
  onRenderer: (mode: "3d" | "2d") => void;
  onPlates: (plates: PlateSummary[]) => void;
  slots?: ToolSlots;
}

function Viewer({ file, plate, renderer, colorBy, onColorBy, onRenderer, onPlates, slots }: ViewerProps) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [selection, setSelection] = useState<Selection>({ lower: 0, upper: 0, move: 0 });
  const [travel, setTravel] = useState(false);
  const [layer1Gaps, setLayer1Gaps] = useState(false);
  const [workers] = useState(createWorkerBridge);
  const preview = useGcodePreview({
    createWorker: workers.create,
    renderer: { mode: renderer, progressivePreview: "off", pixelRatio: "device", frameContent: "object" },
  });

  // The initial color is read once per loaded plate; later changes come from the select control.
  const [initialColor] = useState(colorBy);

  useEffect(() => {
    let live = true;
    workers.clear();
    workers.onLoaded((result) => {
      if (live && renderer === "3d") {
        preview.controls.setQuality(result.ir.segments.count > 100_000 ? "lines" : "auto");
      }
    });
    preview.controls.setKindVisible("travel", false);
    void preview.parse(file, { plate, partialPreview: false }).then((outcome) => {
      if (!live) return;
      if (!outcome.ok) {
        if (!outcome.cancelled) setLoad({ kind: "error", message: outcome.error.message });
        return;
      }
      const loaded = workers.get();
      if (!loaded) {
        setLoad({ kind: "error", message: "The preview could not read this file." });
        return;
      }
      setSelection(allLayers(loaded.analysis.layers));
      const mode = available(initialColor, loaded) ? initialColor : "filament";
      applyColor(preview, loaded, mode);
      if (mode !== initialColor) onColorBy(mode);
      onPlates(loaded.analysis.plates);
      setLoad({ kind: "ready", ...loaded });
    });
    return () => {
      live = false;
      workers.onLoaded(null);
      preview.cancel();
    };
    // The parent remounts this viewer when the file, plate, or renderer changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [file, plate, preview, workers]);

  const { error, parseProgress: progress, disclosure } = preview.state;
  const { canvasRef: attachCanvas } = preview;
  useEffect(() => {
    if (renderer === "3d" && error?.code === "E_RENDERER_LOAD") onRenderer("2d");
  }, [renderer, error, onRenderer]);

  const loaded = load.kind === "ready" ? load : null;
  const analysis = loaded?.analysis;
  const layer = analysis?.layers[selection.upper];
  const moves = moveCount(layer);

  function update(action: ScrubAction) {
    if (!analysis) return;
    const next = scrub(analysis.layers, selection, action);
    setSelection(next);
    preview.controls.setLayerRange(next.lower, next.upper);
    const current = analysis.layers[next.upper];
    if (!current || current.start < 0 || next.move >= moveCount(current)) {
      preview.controls.setScrubPosition(null);
    } else {
      preview.controls.setScrubPosition(current.start + next.move - 1);
    }
  }

  const live = analysis && layer ? progressAt(analysis, selection) : null;

  const percent =
    progress && progress.totalBytes > 0
      ? Math.min(100, Math.round((progress.bytesProcessed / progress.totalBytes) * 100))
      : null;

  const scalar = colorBy === "feature" || colorBy === "filament" ? null : colorBy;
  const range = scalar && analysis ? analysis.ranges[scalar] : null;
  const sum = (key: "model" | "support" | "flushed" | "other" | "total") =>
    analysis?.filaments.reduce((total, f) => total + f[key], 0) ?? 0;

  return (
    <div className="gcode-preview">
      <div className="gcode-toolbar">
        <label>
          Color by{" "}
          <select
            value={colorBy}
            disabled={!loaded}
            onChange={(event) => {
              const value = event.target.value;
              if (!loaded || !isColorBy(value)) return;
              applyColor(preview, loaded, value);
              onColorBy(value);
            }}
          >
            {COLOR_OPTIONS.map((option) => (
              <option key={option.value} value={option.value} disabled={loaded !== null && !available(option.value, loaded)}>
                {option.label}
              </option>
            ))}
          </select>
        </label>
        <label>
          View{" "}
          <select
            value={renderer}
            onChange={(event) => onRenderer(event.target.value === "2d" ? "2d" : "3d")}
          >
            <option value="3d">3D</option>
            <option value="2d">2D</option>
          </select>
        </label>
        {renderer === "3d" && (
          <>
            <button type="button" onClick={() => preview.controls.setView("iso")}>Isometric</button>
            <button type="button" onClick={() => preview.controls.setView("top")}>Top</button>
            <button type="button" onClick={() => preview.controls.frame()}>Fit</button>
          </>
        )}
        <label className="gcode-check">
          <input
            type="checkbox"
            checked={travel}
            onChange={(event) => {
              setTravel(event.target.checked);
              preview.controls.setKindVisible("travel", event.target.checked);
            }}
          />
          Show travel moves
        </label>
        <label className="gcode-check">
          <input
            type="checkbox"
            checked={layer1Gaps}
            disabled={!loaded}
            onChange={(event) => {
              const on = event.target.checked;
              setLayer1Gaps(on);
              if (on && analysis) {
                preview.controls.setLayerRange(0, 0);
                setSelection({ lower: 0, upper: 0, move: 0 });
              }
            }}
          />
          Layer 1 gaps
        </label>
      </div>

      {load.kind === "loading" && (
        <p role="status">
          Loading {file.name}…{percent !== null ? ` ${percent}%` : ""}
        </p>
      )}
      {load.kind === "error" && <p role="alert">Couldn't preview {file.name}: {load.message}</p>}
      {layer1Gaps && analysis && <p className="gcode-gap-note">{analysis.layer1Gaps.summary}</p>}
      {load.kind === "ready" && error && error.code !== "E_RENDERER_LOAD" && (
        <p role="alert">Preview: {error.message}</p>
      )}

      <div className="gcode-stage" hidden={load.kind === "error"}>
        <div className="gcode-canvas-wrap">
          <canvas ref={attachCanvas} className="gcode-canvas" aria-label="G-code toolpath" />
          {layer1Gaps && loaded && <Layer1GapOverlay preview={preview} ir={loaded.ir} marks={loaded.analysis.layer1Gaps.marks} />}
        </div>
        {analysis && (
          <div className="gcode-layers" role="group" aria-label="Layer range">
            <label>
              <span>First layer</span>
              <input
                type="range"
                aria-label="First layer"
                min={1}
                max={analysis.layers.length}
                step={1}
                value={selection.lower + 1}
                disabled={analysis.layers.length === 1}
                aria-valuetext={`Layer ${selection.lower + 1}`}
                onChange={(event) => update({ type: "lower", layer: Number(event.target.value) - 1 })}
              />
              <output>{selection.lower + 1}</output>
            </label>
            <label>
              <span>Last layer</span>
              <input
                type="range"
                aria-label="Last layer"
                min={1}
                max={analysis.layers.length}
                step={1}
                value={selection.upper + 1}
                disabled={analysis.layers.length === 1}
                aria-valuetext={`Layer ${selection.upper + 1}`}
                onChange={(event) => update({ type: "upper", layer: Number(event.target.value) - 1 })}
              />
              <output>{selection.upper + 1}</output>
            </label>
          </div>
        )}
      </div>

      {analysis && layer && (
        <>
          <div className="gcode-toolbar">
            <span>
              Layers {selection.lower + 1}–{selection.upper + 1} of {analysis.layers.length} · Z {layer.z.toFixed(2)} mm ·{" "}
              {formatPrintTime(layer.seconds)}
            </span>
            <button type="button" aria-label="Previous layer" disabled={selection.upper === 0} onClick={() => update({ type: "step", by: -1 })}>−</button>
            <button type="button" aria-label="Next layer" disabled={selection.upper >= analysis.layers.length - 1} onClick={() => update({ type: "step", by: 1 })}>+</button>
            <button
              type="button"
              onClick={() => update({ type: "single" })}
            >
              Single layer
            </button>
            <button
              type="button"
              onClick={() => update({ type: "all" })}
            >
              All layers
            </button>
          </div>
          <label className="gcode-moves">
            <span>Move</span>
            <input
              type="range"
              aria-label="Move"
              min={0}
              max={moves}
              step={1}
              value={selection.move}
              disabled={moves === 0}
              aria-valuetext={`${selection.move} of ${moves} moves`}
              onChange={(event) => update({ type: "move", move: Number(event.target.value) })}
            />
            <output>
              {selection.move} / {moves}
            </output>
          </label>

          {live && (
            <dl className="gcode-live" aria-label="Progress at this layer">
              <div><dt>Layer</dt><dd>{live.layer} / {live.layers}</dd></div>
              <div><dt>Time so far</dt><dd>{formatPrintTime(live.seconds)} of {formatPrintTime(live.totalSeconds)}</dd></div>
              {live.filaments.map((f) => (
                <div key={f.tool}>
                  <dt><Swatch color={f.color} />{filamentName(f.tool, f.material, slots)}</dt>
                  <dd>{f.grams.toFixed(2)} of {f.total.toFixed(2)} g</dd>
                </div>
              ))}
            </dl>
          )}

          <div className="gcode-legend" aria-label="Color legend">
            {colorBy === "feature" &&
              analysis.features.map((feature) => {
                const entry = FEATURES[feature] ?? FEATURES[0];
                return entry ? (
                  <span key={feature}>
                    <Swatch color={entry[1]} />
                    {entry[0]}
                  </span>
                ) : null;
              })}
            {colorBy === "filament" &&
              analysis.filaments.map((f) => (
                <span key={f.tool}>
                  <Swatch color={f.color} />
                  {filamentName(f.tool, f.material, slots)}
                </span>
              ))}
            {scalar &&
              (range ? (
                <>
                  <span>
                    {range[0].toFixed(1)} {UNITS[scalar]}
                  </span>
                  <span className="gcode-ramp" style={{ background: `linear-gradient(to right, ${RAMP.join(", ")})` }} />
                  <span>
                    {range[1].toFixed(1)} {UNITS[scalar]}
                  </span>
                </>
              ) : (
                <span>This file has no data for this color mode.</span>
              ))}
          </div>

          {!analysis.complete && <p role="status">This file is incomplete. The preview shows the part that could be read.</p>}
          {disclosure && <p className="gcode-note">{disclosure}</p>}

          <div className="gcode-table-wrap">
            <table className="gcode-table">
              <caption>Filament usage and print time</caption>
              <thead>
                <tr>
                  <th scope="col">Filament</th>
                  <th scope="col">Model (g)</th>
                  <th scope="col">Support (g)</th>
                  <th scope="col">Flushed (g)</th>
                  <th scope="col">Other (g)</th>
                  <th scope="col">Total (g)</th>
                  <th scope="col">Print time</th>
                </tr>
              </thead>
              <tbody>
                {analysis.filaments.map((f) => (
                  <tr key={f.tool}>
                    <th scope="row">
                      <Swatch color={f.color} />
                      {filamentName(f.tool, f.material, slots)}
                    </th>
                    <td>{f.model.toFixed(2)}</td>
                    <td>{f.support.toFixed(2)}</td>
                    <td>{f.flushed.toFixed(2)}</td>
                    <td>{f.other.toFixed(2)}</td>
                    <td>{f.total.toFixed(2)}</td>
                    <td>{formatPrintTime(f.seconds)}</td>
                  </tr>
                ))}
              </tbody>
              <tfoot>
                <tr>
                  <th scope="row">Total</th>
                  <td>{sum("model").toFixed(2)}</td>
                  <td>{sum("support").toFixed(2)}</td>
                  <td>{sum("flushed").toFixed(2)}</td>
                  <td>{sum("other").toFixed(2)}</td>
                  <td>{sum("total").toFixed(2)}</td>
                  <td>{formatPrintTime(analysis.totalSeconds)}</td>
                </tr>
              </tfoot>
            </table>
          </div>
          <p className="gcode-note">
            {analysis.timeSource === "slicer"
              ? "Total print time comes from the slicer; time per filament is estimated."
              : "Print time is estimated from the toolpath."}{" "}
            Other includes priming, skirts, and brims.
            {analysis.flushSource === "matrix" &&
              " Flushed amounts are estimated from the slicer's flush settings because the file has no flush commands."}
            {analysis.assumedFilament && " Missing filament properties use 1.75 mm diameter and 1.24 g/cm³ density."}
          </p>
        </>
      )}
    </div>
  );
}

function applyColor(preview: ReturnType<typeof useGcodePreview>, loaded: Loaded, mode: ColorBy) {
  const fallback = rgb("#b3b3b3");
  const { analysis, ir } = loaded;
  switch (mode) {
    case "feature":
      preview.controls.setColorMode({
        mode: "feature",
        palette: FEATURES.slice(1).map((entry) => rgb(entry[1])),
        fallback,
      });
      return;
    case "filament": {
      const maxTool = Math.max(0, ...analysis.filaments.map((f) => f.tool), ...ir.tools.map((t) => t.id));
      const palette = Array.from({ length: Math.min(maxTool, 255) + 1 }, (_, i) => {
        const filament = analysis.filaments.find((f) => f.tool === i);
        return rgb(filament?.color ?? FILAMENT_COLORS[i % FILAMENT_COLORS.length] ?? "#e76f51");
      });
      preview.controls.setColorMode({ mode: "tool", palette, fallback });
      return;
    }
    case "speed":
    case "flow":
    case "fan":
    case "temp":
    case "layerTime": {
      const range = analysis.ranges[mode];
      if (!range) {
        preview.controls.setColorMode({ mode: "single", color: fallback });
        return;
      }
      const ramp = RAMP.map(rgb);
      if (mode === "speed") {
        preview.controls.setColorMode({
          mode: "feedrate",
          ramp,
          range: [range[0] * 60, range[1] * 60],
          fallback,
        });
      } else {
        ir.segments.modal = { ...ir.segments.modal, toolPower: analysis.channels[mode] };
        preview.controls.setColorMode({ mode: "power", ramp, range, fallback });
      }
      return;
    }
    default: {
      const unreachable: never = mode;
      return unreachable;
    }
  }
}

export function GcodePreview({ file, slots }: { file: File; slots?: ToolSlots }) {
  const [plate, setPlate] = useState(0);
  const [plates, setPlates] = useState<PlateSummary[]>([]);
  const [renderer, setRenderer] = useState<"3d" | "2d">("3d");
  const [colorBy, setColorBy] = useState<ColorBy>("feature");
  const [source, setSource] = useState(file);
  const [fileSeq, setFileSeq] = useState(0);
  if (file !== source) {
    setSource(file);
    setFileSeq((seq) => seq + 1);
    setPlate(0);
    setPlates([]);
  }
  return (
    <>
      {plates.length > 1 && (
        <label className="gcode-plate">
          Plate{" "}
          <select value={plate} onChange={(event) => setPlate(Number(event.target.value))}>
            {plates.map((p) => (
              <option key={p.index} value={p.index}>
                Plate {p.number ?? p.index + 1}
                {p.displayName ? ` · ${p.displayName}` : ""}
              </option>
            ))}
          </select>
        </label>
      )}
      <Viewer
        key={`${fileSeq}-${plate}-${renderer}`}
        file={file}
        plate={plate}
        renderer={renderer}
        colorBy={colorBy}
        onColorBy={setColorBy}
        onRenderer={setRenderer}
        onPlates={setPlates}
        slots={slots}
      />
    </>
  );
}
