import { useEffect, useMemo, useRef, useState, type Dispatch } from "react";
import { createPortal } from "react-dom";
import { OrientationSuggestion, type Picker } from "./OrientationSuggestion";
import { Copy, LayoutGrid, RotateCcw, Trash2 } from "lucide-react";
import type { Object3D } from "three";
import { errorText } from "../../errorText";
import { printLabPreview, type ModelFile } from "./api";
import { modelFormatOf } from "./decode";
import { disposeMesh, isPreviewTooLargeError } from "./loadMesh";
import { openModel } from "./openModel";
import { arrange, beside, boundsWarning, checkBounds, clearSpot, collides, footprint, layoutOf, overlaps, sizeOf, type Footprint } from "./plateLayout";
import { PlateScene, type SceneItem } from "./PlateScene";
import { MAX_PLATE_MODELS, moved, needsLayout, RESTING, scaled, turned, type PlateAction, type PlateItem, type PlateState } from "./plateState";
import { NumberField } from "./PlateTools";
import { PreviewBoundary } from "./PreviewBoundary";
import { SkippedPreview } from "./SkippedPreview";
import type { Orientation } from "./sessionApi";
import type { PlacedModel } from "./sliceApi";
import { footprintFromStreamed, linearPoseKey, measure3mfPlacement, type Streamed3mfPlacement } from "./stream3mfPlacement";
import { zonesOf, type ColorBand } from "./colorBands";
import { filamentColor } from "./slotMapping";
import { faceDirections, layOnFace, posedFaceNormal, type ModelPose } from "./ViewportScene";
import { formatSize, type BuildVolume } from "./volume";
import "./PlateTools.css";
import "./SlicePlate.css";

export type PlateReport =
  | { kind: "as-saved" }
  | { kind: "loading" }
  | { kind: "blocked"; reason: string }
  | { kind: "ready"; layout: PlacedModel[] };

export interface OrientationPreview {
  suggestion: Orientation;
  before: ModelPose;
  after: ModelPose;
}

type Tool = "move" | "rotate" | "scale" | "face";
const TOOLS: { id: Tool; label: string }[] = [
  { id: "move", label: "Move" },
  { id: "rotate", label: "Rotate" },
  { id: "scale", label: "Scale" },
  { id: "face", label: "Lay on face" },
];
const AXES = ["X", "Y", "Z"] as const;
const ROTATIONS = ["rx", "ry", "rz"] as const;

type Mesh =
  | { kind: "ready"; object: Object3D; source: ArrayBuffer; ownFilaments: boolean; painted: boolean }
  | { kind: "skipped"; thumbnail: string | null; ownFilaments: boolean }
  | { kind: "failed"; text: string };

interface StreamedEntry {
  placement?: Streamed3mfPlacement;
  error?: string;
}

interface Standing {
  item: PlateItem;
  box: Footprint;
}

/** Where each newly added model goes. On a plate with a streamed model, each
 * one also keeps clear of those settled before it. */
function settle(standing: Standing[], arrived: ReadonlySet<number>, volume: BuildVolume, streamed: boolean): Map<number, ModelPose> {
  const poses = new Map<number, ModelPose>();
  const taken = standing.filter(({ item }) => !arrived.has(item.id)).map(({ box }) => box);
  for (const { item, box } of standing) {
    if (!arrived.has(item.id)) continue;
    const others = streamed ? taken : standing.filter((o) => o.item.id !== item.id).map((o) => o.box);
    const find = streamed ? clearSpot : beside;
    const pose = others.some((o) => overlaps(box, o)) ? find(item.pose, box, others, volume) : null;
    // A new pose object marks the model as settled even when it stays put.
    poses.set(item.id, pose ?? { ...item.pose });
    const [x0, y0] = item.pose.offset ?? [0, 0];
    const [x1, y1] = pose?.offset ?? [x0, y0];
    const dx = x1 - x0;
    const dy = y1 - y0;
    taken.push({ min: [box.min[0] + dx, box.min[1] + dy, box.min[2]], max: [box.max[0] + dx, box.max[1] + dy, box.max[2]] });
  }
  return poses;
}

/** Each model file on the plate, read once however many copies stand there. */
function useMeshes(names: string[], sourcesRef: { current: Map<string, ArrayBuffer> }): ReadonlyMap<string, Mesh> {
  const [meshes, setMeshes] = useState<ReadonlyMap<string, Mesh>>(new Map());
  /** The read of each file on the plate. Aborting it frees what it read. */
  const asked = useRef(new Map<string, AbortController>());
  useEffect(() => {
    const reads = asked.current;
    const sources = sourcesRef.current;
    return () => {
      for (const read of reads.values()) read.abort();
      reads.clear();
      sources.clear();
    };
  }, [sourcesRef]);
  const key = names.join("\n");
  useEffect(() => {
    const wanted = new Set(key ? key.split("\n") : []);
    // The scene has already let go of a model that left the plate.
    const gone = [...asked.current.keys()].filter((name) => !wanted.has(name));
    for (const name of gone) {
      asked.current.get(name)?.abort();
      asked.current.delete(name);
      sourcesRef.current.delete(name);
    }
    if (gone.length > 0) setMeshes((all) => new Map([...all].filter(([name]) => wanted.has(name))));
    for (const name of wanted) {
      if (asked.current.has(name)) continue;
      const { signal } = asked.current.set(name, new AbortController()).get(name)!;
      printLabPreview(name).then(async (bytes) => {
        const format = modelFormatOf(name);
        if (!format) throw new Error("This file can't be shown on the plate.");
        const { object, source, ownFilaments, painted } = await openModel(format, bytes, signal);
        if (signal.aborted) {
          disposeMesh(object);
          return;
        }
        signal.addEventListener("abort", () => disposeMesh(object));
        setMeshes((all) => new Map(all).set(name, { kind: "ready", object, source, ownFilaments, painted }));
      }).catch((err) => {
        if (signal.aborted) return;
        if (isPreviewTooLargeError(err)) {
          if (err.source) sourcesRef.current.set(name, err.source);
          setMeshes((all) => new Map(all).set(name, { kind: "skipped", thumbnail: err.thumbnail, ownFilaments: err.ownFilaments }));
        } else {
          setMeshes((all) => new Map(all).set(name, { kind: "failed", text: errorText(err) }));
        }
      });
    }
  }, [key, sourcesRef]);
  return meshes;
}

function label(items: PlateItem[], item: PlateItem): string {
  const same = items.filter((i) => i.model === item.model);
  return same.length > 1 ? `${item.model} (${same.indexOf(item) + 1})` : item.model;
}

/** The slicer's plate: lay out models, give each a filament, and see what fits. */
function plateSize(box: Parameters<typeof sizeOf>[0]): string {
  const [x, y, z] = sizeOf(box);
  return formatSize({ x, y, z });
}

/** A height without a rounding tail. */
function mm(height: number): string {
  return String(Math.round(height * 100) / 100);
}

export function SlicePlate({ onOrient, orientationSlot, orientationDisabled, plate, dispatch, models, volume, filaments, colors, bands, onReport, onReset, orientation, onAnalysisPreview }: {
  onOrient?: () => void;
  orientationSlot?: HTMLElement | null;
  orientationDisabled?: boolean;
  plate: PlateState;
  dispatch: Dispatch<PlateAction>;
  models: ModelFile[];
  volume: BuildVolume;
  /** One label per job filament. */
  filaments: string[];
  /** The color each of them prints in. */
  colors: string[];
  /** Where the print changes filament on the way up. */
  bands: ColorBand[];
  onReport: (report: PlateReport) => void;
  /** Measured overhang orientation from Auto-Tune analysis. */
  orientation?: Orientation;
  /** Report whether that orientation fits the bed for Auto-Tune's one-click apply. */
  onAnalysisPreview?: (preview: OrientationPreview | null) => void;
  /** Puts the plate back as the file has it. Left out when it already is. */
  onReset?: () => void;
}) {
  const [preview, setPreview] = useState<ModelPose | null>(null);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [tool, setTool] = useState<Tool>("move");
  const [adding, setAdding] = useState("");
  const [revision, setRevision] = useState(0);
  const sourcesRef = useRef(new Map<string, ArrayBuffer>());
  const measuringRef = useRef(new Map<string, AbortController>());
  const [streamedState, setStreamedState] = useState<ReadonlyMap<string, StreamedEntry>>(new Map());
  const [measureTick, setMeasureTick] = useState(0);
  const names = useMemo(() => [...new Set(plate.items.map((i) => i.model))], [plate.items]);
  const meshes = useMeshes(names, sourcesRef);
  const objects = useMemo(() => {
    const ready = new Map<string, Object3D>();
    for (const [name, mesh] of meshes) if (mesh.kind === "ready") ready.set(name, mesh.object);
    return ready;
  }, [meshes]);

  useEffect(() => {
    const inFlight = measuringRef.current;
    return () => {
      for (const ctrl of inFlight.values()) ctrl.abort();
      inFlight.clear();
    };
  }, []);

  const placed = useMemo(() => plate.items.flatMap((item) => {
    const object = objects.get(item.model);
    if (!object) return [];
    const box = footprint(object, item.pose, volume);
    return [{ item, object, box, verdict: checkBounds(box, volume) }];
  }), [plate.items, objects, volume]);

  // Validate Auto-Tune's measured overhang against the actual preview, including
  // saved 3MF bed offsets. Keep the user's XY position where possible.
  const single = placed.length === 1 && plate.items.length === 1 ? placed[0] : undefined;
  const analysisObject = single?.object;
  const analysisBefore = single?.item.pose;
  const analysisPreview = useMemo<OrientationPreview | null>(() => {
    if (!analysisObject || !analysisBefore || !orientation) return null;
    let after = layOnFace(analysisBefore, orientation.normal, orientation.turnOnBed);
    const box = footprint(analysisObject, after, volume);
    if (checkBounds(box, volume) === "off-bed") {
      after = moved(after, -(box.min[0] + box.max[0]) / 2, -(box.min[1] + box.max[1]) / 2);
    }
    return checkBounds(footprint(analysisObject, after, volume), volume) === "fits"
      ? { suggestion: orientation, before: analysisBefore, after } : null;
  }, [analysisObject, analysisBefore, orientation, volume]);
  useEffect(() => onAnalysisPreview?.(analysisPreview), [onAnalysisPreview, analysisPreview]);

  const many = filaments.length > 1;
  const brings = placed.some(({ item }) => {
    const mesh = meshes.get(item.model);
    return placed.length === 1 && mesh?.kind === "ready" && (mesh.ownFilaments || (mesh.painted && item.filament === null));
  });
  const base = placed[0]?.item.filament ?? 1;
  // The slicer changes color by height only on a plate that starts as one filament.
  const mixed = brings || placed.some(({ item }) => (item.filament ?? 1) !== base);
  const top = Math.max(0, ...placed.map(({ box }) => box.max[2]));
  const zones = useMemo(
    () => (many && bands.length > 0 && !mixed && top > 0 ? zonesOf(bands, top, base) : []),
    [many, bands, mixed, top, base],
  );
  const sceneItems = useMemo<SceneItem[]>(() => placed.map(({ item, object, box, verdict }) => {
    const mesh = meshes.get(item.model);
    const own = placed.length === 1 && mesh?.kind === "ready" && (mesh.ownFilaments || (mesh.painted && item.filament === null));
    return {
      id: item.id, object, pose: item.pose, box, outside: verdict !== "fits",
      color: many && !own ? colors[(item.filament ?? 1) - 1] ?? filamentColor((item.filament ?? 1) - 1) : "#c8ccd0",
      zones: zones.map((zone) => ({ from: zone.from, color: colors[zone.filament - 1] ?? filamentColor(zone.filament - 1) })),
    };
  }), [placed, colors, many, meshes, zones]);

  const failed = names.flatMap((name) => {
    const mesh = meshes.get(name);
    return mesh?.kind === "failed" ? [{ name, text: mesh.text }] : [];
  });
  const skipped = names.flatMap((name) => {
    const mesh = meshes.get(name);
    return mesh?.kind === "skipped" ? [{ name, thumbnail: mesh.thumbnail, ownFilaments: mesh.ownFilaments }] : [];
  });
  const loading = names.some((name) => !meshes.has(name));
  const custom = needsLayout(plate);

  // Measure skipped 3MF models only when a custom layout needs placement matrices.
  useEffect(() => {
    const wanted = new Set(names);
    for (const [name, ctrl] of measuringRef.current) {
      if (!wanted.has(name)) {
        ctrl.abort();
        measuringRef.current.delete(name);
      }
    }
    if (!custom) return;

    for (const name of names) {
      const mesh = meshes.get(name);
      if (mesh?.kind !== "skipped") continue;
      if (measuringRef.current.has(name)) continue;
      const existing = streamedState.get(name);
      if (existing?.error) continue;
      const itemPoses = plate.items.filter((item) => item.model === name).map((item) => item.pose);
      const missingPoses = itemPoses.filter((pose) => !existing?.placement?.posedBounds[linearPoseKey(pose)]);
      if (missingPoses.length === 0) continue;

      const ctrl = new AbortController();
      measuringRef.current.set(name, ctrl);
      const run = async () => {
        let bytes = sourcesRef.current.get(name);
        if (bytes && bytes.byteLength > 0) {
          sourcesRef.current.delete(name);
        } else {
          bytes = await printLabPreview(name);
        }
        if (ctrl.signal.aborted) return;
        const { placement, source } = await measure3mfPlacement(bytes, missingPoses, ctrl.signal);
        if (ctrl.signal.aborted) return;
        if (source.byteLength > 0) sourcesRef.current.set(name, source);
        setStreamedState((all) => {
          const prev = all.get(name)?.placement;
          const merged: Streamed3mfPlacement = prev
            ? {
                ...placement,
                posedBounds: { ...prev.posedBounds, ...placement.posedBounds },
              }
            : placement;
          return new Map(all).set(name, { placement: merged });
        });
      };
      void run()
        .catch((err) => {
          if (ctrl.signal.aborted) return;
          setStreamedState((all) => new Map(all).set(name, { error: errorText(err) }));
        })
        .finally(() => {
          if (measuringRef.current.get(name) === ctrl) {
            measuringRef.current.delete(name);
            if (!ctrl.signal.aborted) setMeasureTick((n) => n + 1);
          }
        });
    }
  }, [custom, names, meshes, plate.items, streamedState, measureTick]);

  const streamedPlacements = useMemo(() => {
    const map = new Map<string, Streamed3mfPlacement>();
    for (const name of names) {
      const placement = streamedState.get(name)?.placement;
      if (placement) map.set(name, placement);
    }
    return map;
  }, [names, streamedState]);

  const hasUnmeasurable = custom && skipped.some(({ name }) => Boolean(streamedState.get(name)?.error));

  const streamed = useMemo<Standing[]>(() => plate.items.flatMap((item) => {
    if (meshes.get(item.model)?.kind !== "skipped") return [];
    const placement = streamedPlacements.get(item.model);
    const box = placement ? footprintFromStreamed(placement, item.pose, volume) : null;
    return box ? [{ item, box }] : [];
  }), [plate.items, meshes, streamedPlacements, volume]);
  const withStreamed = custom && skipped.length > 0;
  const measuring = withStreamed && plate.items.some((item) => meshes.get(item.model)?.kind === "skipped"
    && !streamedState.get(item.model)?.error && !streamed.some((s) => s.item.id === item.id));
  /** Every known footprint, shown or streamed. */
  const standing = useMemo<Standing[]>(() => (withStreamed ? [...placed, ...streamed] : placed), [withStreamed, placed, streamed]);

  /** Models just added, by the pose they arrived with. */
  const [arrivals, setArrivals] = useState<ReadonlyMap<number, ModelPose>>(new Map());
  // A 3MF still being read may turn out to be streamed.
  const awaiting = withStreamed ? loading || measuring : names.some((name) => !meshes.has(name) && modelFormatOf(name) === "3mf");
  const settling = useMemo(() => {
    if (awaiting) return new Map<number, ModelPose>();
    const arrived = new Set(plate.items.filter((item) => arrivals.get(item.id) === item.pose).map((item) => item.id));
    return arrived.size > 0 ? settle(standing, arrived, volume, withStreamed) : new Map<number, ModelPose>();
  }, [awaiting, plate.items, arrivals, standing, volume, withStreamed]);
  const unsettled = withStreamed && settling.size > 0;

  const warnings = useMemo(() => {
    const list: string[] = [];
    for (const { item, verdict } of placed) {
      const text = boundsWarning(label(plate.items, item), verdict, volume);
      if (text) list.push(text);
    }
    for (const { item, box } of streamed) {
      const text = boundsWarning(label(plate.items, item), checkBounds(box, volume), volume);
      if (text) list.push(text);
    }
    return list;
  }, [placed, plate.items, streamed, volume]);

  // Streamed models aren't drawn on the plate, so overlaps there are spelled out.
  const clashes = useMemo(() => {
    if (!withStreamed || unsettled) return [];
    const order = [...standing].sort((a, b) => a.item.id - b.item.id);
    return order.flatMap(({ item, box }, i) => {
      const hit = order.slice(0, i).find((o) => collides(box, o.box));
      return hit ? [`${label(plate.items, item)} overlaps ${label(plate.items, hit.item)}. Auto-arrange, move or remove a model.`] : [];
    });
  }, [withStreamed, unsettled, standing, plate.items]);

  const report = useMemo<PlateReport>(() => {
    if (!custom) return { kind: "as-saved" };
    if (plate.items.length === 0) return { kind: "blocked", reason: "Add a model to the plate to slice." };
    if (failed.length > 0) return { kind: "blocked", reason: "Remove the model that couldn't be shown, or reset the plate." };
    if (hasUnmeasurable) {
      return { kind: "blocked", reason: "Couldn't measure the oversized model for a custom layout. Slice as saved or reset the plate." };
    }
    if (unsettled) return { kind: "loading" };
    if (warnings.length > 0) return { kind: "blocked", reason: "Fix the models outside the build volume to slice." };
    if (clashes.length > 0) return { kind: "blocked", reason: "Separate the overlapping models to slice." };
    const layout = layoutOf(plate.items, objects, volume, streamedPlacements);
    if (!layout) return { kind: "loading" };
    const only = layout.length === 1 ? meshes.get(layout[0].model) : undefined;
    if ((only?.kind === "ready" || only?.kind === "skipped") && only.ownFilaments) {
      return { kind: "ready", layout: [{ model: layout[0].model, matrix: layout[0].matrix }] };
    }
    return { kind: "ready", layout };
  }, [custom, plate.items, failed.length, hasUnmeasurable, unsettled, warnings.length, clashes.length, objects, meshes, streamedPlacements, volume]);
  useEffect(() => onReport(report), [report, onReport]);

  const current = placed.find(({ item }) => item.id === plate.selected);
  const selected = plate.items.find((i) => i.id === plate.selected);
  const currentObject = current?.object;
  const faces = useMemo(() => (tool === "face" && currentObject ? faceDirections(currentObject) : []), [tool, currentObject]);

  const latest = useRef(plate);
  useEffect(() => {
    latest.current = plate;
  }, [plate]);

  useEffect(() => {
    if (settling.size > 0) dispatch({ type: "arrange", poses: settling });
  }, [settling, dispatch]);

  function setPose(id: number, pose: ModelPose) {
    dispatch({ type: "pose", id, pose });
  }

  function drag(id: number, dx: number, dy: number) {
    const item = latest.current.items.find((i) => i.id === id);
    if (!item) return;
    const pose = moved(item.pose, dx, dy);
    latest.current = { ...latest.current, items: latest.current.items.map((i) => (i.id === id ? { ...i, pose } : i)) };
    setPose(id, pose);
  }

  function arrangeAll() {
    dispatch({ type: "arrange", poses: arrange(standing.map(({ item, box }) => ({ id: item.id, pose: item.pose, box })), volume) });
    setRevision((n) => n + 1);
  }

  const source = standing.find(({ item }) => item.id === plate.selected);
  function duplicate() {
    if (!source) return;
    const others: Footprint[] = standing.map((p) => p.box);
    const find = withStreamed ? clearSpot : beside;
    const pose = find(source.item.pose, source.box, others, volume) ?? moved(source.item.pose, sizeOf(source.box)[0] + 12, 0);
    dispatch({ type: "duplicate", id: source.item.id, pose });
  }

  const toAdd = models.some((m) => m.name === adding) ? adding : (models[0]?.name ?? "");
  const full = plate.items.length >= MAX_PLATE_MODELS;
  const selectedMesh = selected ? meshes.get(selected.model) : undefined;
  const fixed = plate.items.length === 1 && (selectedMesh?.kind === "ready" || selectedMesh?.kind === "skipped") && selectedMesh.ownFilaments;

  const shown = useMemo(() => sceneItems.map((entry) => {
    if (entry.id !== plate.selected) return entry;
    const box = preview ? footprint(entry.object, preview, volume) : entry.box;
    return { ...entry, pose: preview ?? entry.pose, box, outside: checkBounds(box, volume) !== "fits", highlight: picker?.highlight };
  }), [preview, sceneItems, plate.selected, volume, picker]);
  const [wide, setWide] = useState(false);
  const stage = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!stage.current || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => setWide(window.innerWidth >= 2400 && entry.contentRect.width >= 1200));
    observer.observe(stage.current);
    return () => observer.disconnect();
  }, []);
  const compare = wide && preview !== null;
  const toolbar = (
    <div className="slice-plate-float" role="toolbar" aria-label="Plate tools">
      <div className="float-group" role="group" aria-label="Plate transform">
        {TOOLS.map(({ id, label: text }) => (
          <button key={id} type="button" aria-pressed={tool === id} disabled={!selected || !current} onClick={() => setTool(id)}>{text}</button>
        ))}
      </div>
      <div className="float-group" role="group" aria-label="Plate layout">
        <button type="button" aria-label="Auto-arrange" title="Auto-arrange" disabled={standing.length === 0 || loading || measuring} onClick={arrangeAll}>
          <LayoutGrid size={15} aria-hidden="true" />
        </button>
        {selected && (
          <>
            <button type="button" aria-label="Duplicate" title="Duplicate" disabled={!source || full || measuring} onClick={duplicate}><Copy size={15} aria-hidden="true" /></button>
            <button type="button" aria-label="Reset model" title="Reset model" onClick={() => {
              setPose(selected.id, RESTING);
              setRevision((n) => n + 1);
            }}><RotateCcw size={15} aria-hidden="true" /></button>
            <button type="button" aria-label="Delete" title="Take off the plate" onClick={() => dispatch({ type: "remove", id: selected.id })}><Trash2 size={15} aria-hidden="true" /></button>
          </>
        )}
      </div>
      {selected && current && (
        <div className="float-group float-fields" key={`${selected.id}:${tool}:${revision}`}>
          {tool === "move" && AXES.slice(0, 2).map((axis, i) => {
            const center = (current.box.min[i] + current.box.max[i]) / 2;
            return (
              <NumberField key={axis} label={`Position ${axis} (mm)`} value={center + volume.size[i] / 2}
                onChange={(value) => {
                  const by = value - volume.size[i] / 2 - center;
                  setPose(selected.id, i === 0 ? moved(selected.pose, by, 0) : moved(selected.pose, 0, by));
                }} />
            );
          })}
          {tool === "rotate" && ROTATIONS.map((axis, i) => (
            <NumberField key={axis} label={`Rotate ${AXES[i]} (°)`} value={(selected.pose[axis] * 180) / Math.PI}
              onChange={(value) => setPose(selected.id, turned(selected.pose, axis, value))} />
          ))}
          {tool === "rotate" && (
            <button type="button" onClick={() => {
              setPose(selected.id, { ...selected.pose, rz: selected.pose.rz + Math.PI / 2 });
              setRevision((n) => n + 1);
            }}>Turn 90°</button>
          )}
          {tool === "scale" && (
            <NumberField label="Scale (%)" min={1} value={(selected.pose.scale?.[0] ?? 1) * 100}
              onChange={(value) => setPose(selected.id, scaled(selected.pose, Math.min(value, 100_000) / 100))} />
          )}
          {tool === "face" && (
            <label className="print-lab-plate-field">
              <span>Face to lay down</span>
              <select value="" onChange={(event) => {
                const face = faces[Number(event.target.value)];
                if (event.target.value !== "" && face) {
                  setPose(selected.id, layOnFace(selected.pose, posedFaceNormal(current.object, selected.pose, face.normal)));
                }
              }}>
                <option value="">Click a face or choose one…</option>
                {faces.map((face, i) => (
                  <option key={i} value={i}>
                    Face {i + 1}: {face.normal.map((v) => Math.round(v * 100) / 100).join(", ")} ({Math.round(face.area)} mm²)
                  </option>
                ))}
              </select>
            </label>
          )}
          <span className="float-note">Size {plateSize(current.box)}</span>
        </div>
      )}
    </div>
  );

  return (
    <section ref={stage} className="slice-plate" aria-label="Build plate">
      {orientationSlot && selected && selectedMesh?.kind === "ready" && createPortal(
        <OrientationSuggestion onOpen={onOrient} key={selected.id} name={selected.model} pose={selected.pose} object={selectedMesh.object}
          source={selectedMesh.source} volume={volume} onPreview={setPreview} onPick={setPicker}
          disabled={orientationDisabled || selected.locked === true} scope={JSON.stringify([models.find((m) => m.name === selected.model)?.modified, plate.items.filter((item) => item.id !== selected.id)])}
          onApply={(pose) => setPose(selected.id, pose)} />, orientationSlot)}
      <div className={compare ? "orientation-compare" : "orientation-single"}>
      {compare && <PreviewBoundary hint="Use the Before switch.">
        <PlateScene items={sceneItems} selected={plate.selected} volume={volume} onSelect={() => {}}>
          <strong>Before</strong>
        </PlateScene>
      </PreviewBoundary>}
      <PreviewBoundary hint="The plate tools and list still work." tools={toolbar}>
        <PlateScene
          items={shown}
          volume={volume}
          selected={plate.selected}
          onSelect={(id) => dispatch({ type: "select", id })}
          onDrag={!picker && !preview && tool === "move" ? drag : undefined}
          decorative={!!picker?.select}
          onFace={picker?.select ? (id, normal) => { if (id === selected?.id) picker.select?.(normal); } : !preview && tool === "face" ? (id, normal) => {
            const item = plate.items.find((i) => i.id === id);
            if (item) setPose(id, layOnFace(item.pose, normal));
          } : undefined}
        >
          {compare && <strong>After</strong>}
          {toolbar}
        </PlateScene>
      </PreviewBoundary>
      </div>
      {loading && <p role="status" className="slice-note">Loading models onto the plate…</p>}
      {failed.map(({ name, text }) => <p key={name} role="alert">Couldn't show {name}: {text}</p>)}
      {skipped.length > 0 && (
        <div className="slice-plate-skipped-list">
          {skipped.map(({ name, thumbnail }) => {
            const measureError = custom ? streamedState.get(name)?.error : undefined;
            const singleModel = plate.items.length === 1 && plate.items[0].model === name;
            return (
              <SkippedPreview
                key={name}
                model={name}
                label={name}
                thumbnail={thumbnail}
                variant="plate"
                note={measureError ? `Couldn't measure this file for a custom layout: ${measureError}` : undefined}
                actions={
                  measureError && singleModel ? (
                    <button
                      type="button"
                      onClick={() => (onReset ? onReset() : dispatch({ type: "reset", model: name }))}
                    >
                      Slice as saved
                    </button>
                  ) : undefined
                }
              />
            );
          })}
        </div>
      )}
      {zones.length > 1 && (
        <div className="slice-plate-bands">
          <span>Colors by height</span>
          <ol aria-label="Colors by height">
            {zones.map((zone) => (
              <li key={zone.from}>
                <span className="gcode-swatch" style={{ background: colors[zone.filament - 1] }} />
                {mm(zone.from)}–{mm(zone.to ?? top)} mm: {filaments[zone.filament - 1]}
              </li>
            ))}
          </ol>
        </div>
      )}
      {many && bands.length > 0 && mixed && (
        <p className="slice-note">
          Color changes by height need a plate that starts with one filament. This one uses more, so the slicer may skip them.
        </p>
      )}
      <div className="slice-plate-warnings" aria-live="polite">
        {[...warnings, ...clashes].map((text) => <p key={text} className="slice-plate-warning">{text}</p>)}
        {!custom && warnings.length > 0 && (
          <p className="slice-note">Left as it is, the slicer places this model itself.</p>
        )}
      </div>

      <div className="slice-plate-bar">
        {plate.items.length === 0 ? <p className="slice-note">The plate is empty.</p> : (
          <ul className="slice-plate-list" aria-label="Models on the plate">
            {plate.items.map((item) => (
              <li key={item.id}>
                <button type="button" aria-pressed={item.id === plate.selected} onClick={() => dispatch({ type: "select", id: item.id })}>
                  {filaments.length > 1 && <span className="gcode-swatch" style={{ background: colors[(item.filament ?? 1) - 1] }} />}
                  {label(plate.items, item)}
                </button>
              </li>
            ))}
          </ul>
        )}
        {selected && filaments.length > 1 && (fixed ? (
          <p className="slice-note">This 3MF sets its own filaments. Add them in the file's order.</p>
        ) : (
          <label className="print-lab-plate-field">
            <span>Filament for {label(plate.items, selected)}</span>
            <select value={selected.filament ?? ""} onChange={(event) => dispatch({
              type: "filament", id: selected.id, filament: event.target.value === "" ? null : Number(event.target.value),
            })}>
              <option value="">{plate.items.length === 1 && selectedMesh?.kind === "ready" && selectedMesh.painted ? "As painted" : `Default (${filaments[0]})`}</option>
              {filaments.map((name, i) => <option key={i} value={i + 1}>{name}</option>)}
            </select>
          </label>
        ))}
        <div className="slice-plate-add">
          <label className="print-lab-plate-field">
            <span>Add to plate</span>
            <select value={toAdd} onChange={(event) => setAdding(event.target.value)}>
              {models.map((m) => <option key={m.name}>{m.name}</option>)}
            </select>
          </label>
          <button type="button" disabled={!toAdd || full} onClick={() => {
            const pose = { ...RESTING };
            setArrivals((all) => new Map(all).set(plate.nextId, pose));
            dispatch({ type: "add", model: toAdd, pose });
          }}>Add model</button>
          {onReset && <button type="button" className="quiet" onClick={onReset}>Reset plate</button>}
        </div>
      </div>
    </section>
  );
}
