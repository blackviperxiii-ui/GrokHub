import { FeatureRole, MoveKind, type DialectMetadata, type PlateSummary, type ToolpathIR } from "@chestnutlabs/toolpath-core";

export type ScalarMode = "flow" | "fan" | "temp" | "layerTime";

export interface PreviewLayer {
  z: number;
  start: number;
  end: number;
  seconds: number;
}

export interface FilamentStats {
  tool: number;
  material: string;
  color: string;
  model: number;
  support: number;
  flushed: number;
  other: number;
  total: number;
  flushVolume: number;
  seconds: number;
}

export interface GcodeAnalysis {
  layers: PreviewLayer[];
  filaments: FilamentStats[];
  features: number[];
  plates: PlateSummary[];
  plate: number;
  totalSeconds: number;
  timeSource: "slicer" | "estimated";
  flushSource: "gcode" | "matrix" | "none";
  assumedFilament: boolean;
  complete: boolean;
  ranges: Record<ScalarMode | "speed", [number, number] | null>;
  channels: Record<ScalarMode, Float32Array>;
  /** Grams of each filament, in `filaments` order, used up to the end of each layer. */
  usedByLayer: Float32Array;
  /** Read-only first-layer gap check for articulated prints. */
  layer1Gaps: Layer1GapReport;
}

export interface GapMark {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  kind: "brim" | "closed";
}

export interface Layer1GapReport {
  brimBetweenIslands: number;
  closedGaps: number;
  marks: GapMark[];
  summary: string;
}

type Category = "model" | "support" | "flushed" | "other";

interface Accumulator {
  model: number;
  support: number;
  flushed: number;
  other: number;
  retracted: number;
  e: number;
  extraSeconds: number;
  estimatedFlushVolume: number;
  byLayer: Float64Array;
}

export const FILAMENT_COLORS = ["#e76f51", "#3a86ff", "#2a9d8f", "#e9c46a", "#9b5de5", "#f15bb5", "#00bbf9", "#8ac926"];

function classify(name: string): Category {
  const n = name.trim().toLowerCase();
  if (n.includes("support") || n === "raft") return "support";
  if (n.includes("tower") || n.includes("flush") || n.includes("purge")) return "flushed";
  if (n === "custom" || n.includes("skirt") || n.includes("brim")) return "other";
  return "model";
}

function numbers(value: string | undefined): number[] {
  if (value === undefined) return [];
  return value
    .replace(/[[\]"]/g, "")
    .split(/[,;]/)
    .map((v) => Number(v.trim()));
}

function positive(values: number[], index: number, fallback: number): number {
  const v = values[index] ?? values[0];
  return v !== undefined && Number.isFinite(v) && v > 0 ? v : fallback;
}

function duration(value: string | undefined): number | null {
  if (!value) return null;
  let seconds = 0;
  let found = false;
  for (const m of value.matchAll(/(\d+(?:\.\d+)?)\s*([dhms])/gi)) {
    found = true;
    const n = Number(m[1]);
    const unit = (m[2] ?? "").toLowerCase();
    seconds += n * (unit === "d" ? 86400 : unit === "h" ? 3600 : unit === "m" ? 60 : 1);
  }
  return found ? seconds : null;
}

const WORD = /([A-Z])\s*([+-]?(?:\d+(?:\.\d*)?|\.\d+))/gi;

function params(code: string, from: number): Record<string, number> {
  const out: Record<string, number> = {};
  WORD.lastIndex = from;
  let m: RegExpExecArray | null;
  while ((m = WORD.exec(code)) !== null) {
    out[(m[1] ?? "").toUpperCase()] = Number(m[2]);
  }
  return out;
}

function rangeOf(values: Float32Array): [number, number] | null {
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < values.length; i++) {
    const v = values[i] ?? NaN;
    if (Number.isFinite(v)) {
      if (v < min) min = v;
      if (v > max) max = v;
    }
  }
  return min === Infinity ? null : [min, max];
}

const SETTINGS = new Set([
  "filament_density",
  "filament_diameter",
  "filament_colour",
  "filament_type",
  "flush_volumes_matrix",
  "flush_multiplier",
  "single_extruder_multi_material",
  "estimated printing time (normal mode)",
  "total estimated time",
]);

export function analyzeGcode(
  text: string,
  ir: ToolpathIR,
  metadata: DialectMetadata | undefined,
): GcodeAnalysis {
  const s = ir.segments;
  const count = s.count;
  const tools = new Map<number, Accumulator>();
  const settings = new Map<string, string>();
  const transitions: [number, number, number][] = [];
  const layerExtra = new Float64Array(ir.layers.length);
  const fan = new Float32Array(count).fill(NaN);
  const temp = new Float32Array(count).fill(NaN);
  const flow = new Float32Array(count).fill(NaN);
  const layerTime = new Float32Array(count).fill(NaN);
  const speed = new Float32Array(count).fill(NaN);

  const get = (id: number): Accumulator => {
    let a = tools.get(id);
    if (!a) {
      a = {
        model: 0,
        support: 0,
        flushed: 0,
        other: 0,
          retracted: 0,
        e: 0,
        extraSeconds: 0,
        estimatedFlushVolume: 0,
        byLayer: new Float64Array(ir.layers.length),
      };
      tools.set(id, a);
    }
    return a;
  };

  // Settings and filament properties are often written after the toolpath.
  for (let start = 0; start < text.length; ) {
    let end = text.indexOf("\n", start);
    if (end < 0) end = text.length;
    if (text.charCodeAt(start) === 59) {
      const eq = text.indexOf("=", start);
      const colon = text.indexOf(":", start);
      let sep = -1;
      if (eq >= 0 && eq < end) sep = eq;
      if (colon >= 0 && colon < end && (sep < 0 || colon < sep)) sep = colon;
      if (sep >= 0 && sep - start < 60) {
        const key = text.slice(start + 1, sep).trim().toLowerCase();
        if (SETTINGS.has(key)) settings.set(key, text.slice(sep + 1, end).trim());
      }
    }
    start = end + 1;
  }
  for (const [key, value] of Object.entries(metadata?.raw ?? {})) {
    if (SETTINGS.has(key) && !settings.has(key)) settings.set(key, value);
  }

  let tool = 0;
  let usedTool = false;
  let relativeE = false;
  let relativeXYZ = false;
  let unit = 1;
  let feed = 0;
  let x = 0;
  let y = 0;
  let z = 0;
  let category: Category = "model";
  let flushing = false;
  let explicitFlush = false;
  let fanValue = NaN;
  let tempValue = NaN;
  let seg = 0;
  let currentLayer = 0;

  const hasLayerMarkers = /^;\s*(?:LAYER_CHANGE|CHANGE_LAYER|LAYER:\s*\d+)/im.test(text);
  let inLayers = !hasLayerMarkers;

  const fill = (until: number) => {
    while (seg < count && (s.srcByte[seg] ?? 0) < until) {
      fan[seg] = fanValue;
      temp[seg] = tempValue;
      currentLayer = s.layer[seg] ?? 0;
      seg++;
    }
  };

  for (let start = 0; start < text.length; ) {
    let end = text.indexOf("\n", start);
    if (end < 0) end = text.length;
    const line = text.slice(start, end).trim();
    fill(start);
    start = end + 1;
    if (!line) continue;

    const semi = line.indexOf(";");
    if (semi >= 0) {
      const comment = line.slice(semi + 1).trim();
      const c = comment.charCodeAt(0);
      // F, f, T, t, L, l, C, c cover the annotations used below.
      if (c === 70 || c === 102 || c === 84 || c === 116 || c === 76 || c === 108 || c === 67 || c === 99) {
        if (/^FLUSH_START\b/i.test(comment)) {
          flushing = true;
          explicitFlush = true;
        } else if (/^FLUSH_END\b/i.test(comment)) {
          flushing = false;
        } else if (/^(?:TYPE|FEATURE)\s*:/i.test(comment)) {
          category = classify(comment.slice(comment.indexOf(":") + 1));
        } else if (/^(?:LAYER_CHANGE|CHANGE_LAYER|LAYER:\s*\d+)/i.test(comment)) {
          inLayers = true;
        }
      }
    }
    let code = semi >= 0 ? line.slice(0, semi).trim() : line;
    if (!code) continue;
    const star = code.indexOf("*");
    if (star >= 0) code = code.slice(0, star).trim();

    const match = /^([GMT])0*(\d+)(?=$|[\sA-Z.*])/i.exec(code);
    if (!match) {
      if (code.startsWith("START_PRINT")) {
        const m = /EXTRUDER_TEMP=([\d.]+)/i.exec(code);
        if (m) tempValue = Number(m[1]);
      }
      continue;
    }
    const letter = (match[1] ?? "").toUpperCase();
    const num = Number(match[2]);
    const rest = match[0].length;

    if (letter === "T") {
      if (num <= 63) {
        if (usedTool && num !== tool) transitions.push([tool, num, s.layer[Math.min(seg, count - 1)] ?? 0]);
        if (num !== tool && settings.get("single_extruder_multi_material") !== "0") {
          // A shared nozzle recovers the retraction made before the filament change.
          const previous = tools.get(tool);
          if (previous && previous.retracted > 0) {
            get(num).retracted += previous.retracted;
            previous.retracted = 0;
          }
        }
        tool = num;
        usedTool = true;
      }
      continue;
    }
    if (letter === "M") {
      if (num === 82) relativeE = false;
      else if (num === 83) relativeE = true;
      else if (num === 104 || num === 109) {
        const p = params(code, rest);
        const v = p.S ?? p.R;
        if (v !== undefined) tempValue = v;
      } else if (num === 106) {
        const p = params(code, rest);
        if (p.P === undefined || p.P === 0) {
          fanValue = Math.max(0, Math.min(100, ((p.S ?? 255) / 255) * 100));
        }
      } else if (num === 107) {
        fanValue = 0;
      }
      continue;
    }
    if (letter !== "G") continue;
    if (num === 90) relativeXYZ = false;
    else if (num === 91) relativeXYZ = true;
    else if (num === 20) unit = 25.4;
    else if (num === 21) unit = 1;
    else if (num === 92) {
      const p = params(code, rest);
      const a = get(tool);
      if (p.E !== undefined) a.e = p.E * unit;
      else if (code.slice(rest).trim() === "") a.e = 0;
      if (p.X !== undefined) x = p.X * unit;
      if (p.Y !== undefined) y = p.Y * unit;
      if (p.Z !== undefined) z = p.Z * unit;
    } else if (num === 4) {
      const p = params(code, rest);
      const seconds = (p.P ?? 0) / 1000 + (p.S ?? 0);
      get(tool).extraSeconds += seconds;
      if (currentLayer < layerExtra.length) layerExtra[currentLayer] = (layerExtra[currentLayer] ?? 0) + seconds;
    } else if (num >= 0 && num <= 3) {
      const p = params(code, rest);
      if (p.F !== undefined) feed = p.F * unit;
      const nx = p.X === undefined ? x : relativeXYZ ? x + p.X * unit : p.X * unit;
      const ny = p.Y === undefined ? y : relativeXYZ ? y + p.Y * unit : p.Y * unit;
      const nz = p.Z === undefined ? z : relativeXYZ ? z + p.Z * unit : p.Z * unit;
      const moving = nx !== x || ny !== y || nz !== z || num === 2 || num === 3;
      x = nx;
      y = ny;
      z = nz;
      if (p.E === undefined) continue;
      const a = get(tool);
      const value = p.E * unit;
      const delta = relativeE ? value : value - a.e;
      a.e = relativeE ? a.e + value : value;
      if (!Number.isFinite(delta) || delta === 0) continue;
      usedTool = true;
      if (delta < 0) {
        a.retracted -= delta;
      } else {
        const recovered = Math.min(a.retracted, delta);
        a.retracted -= recovered;
        const deposited = delta - recovered;
        const kind: Category = flushing ? "flushed" : !inLayers ? "other" : category;
        a[kind] += deposited;
        const at = s.layer[Math.min(seg, count - 1)] ?? 0;
        if (at < a.byLayer.length) a.byLayer[at] = (a.byLayer[at] ?? 0) + deposited;
      }
      if (!moving && feed > 0) {
        const seconds = (Math.abs(delta) / feed) * 60;
        a.extraSeconds += seconds;
        if (currentLayer < layerExtra.length) layerExtra[currentLayer] = (layerExtra[currentLayer] ?? 0) + seconds;
      }
    }
  }
  fill(Infinity);

  const matrix = numbers(settings.get("flush_volumes_matrix"));
  const multiplier = numbers(settings.get("flush_multiplier"))[0] ?? 1;
  let flushSource: GcodeAnalysis["flushSource"] = explicitFlush ? "gcode" : "none";
  if (!explicitFlush && transitions.length > 0 && matrix.length > 1 && settings.get("single_extruder_multi_material") !== "0") {
    const n = Math.round(Math.sqrt(matrix.length));
    if (n * n === matrix.length) {
      for (const [from, to, at] of transitions) {
        if (from >= n || to >= n) continue;
        const volume = (matrix[from * n + to] ?? 0) * multiplier;
        if (Number.isFinite(volume) && volume > 0) {
          const next = get(to);
          next.estimatedFlushVolume += volume;
          const cross = Math.PI * (positive(numbers(settings.get("filament_diameter")), to, 1.75) / 2) ** 2;
          if (at < next.byLayer.length) next.byLayer[at] = (next.byLayer[at] ?? 0) + volume / cross;
          flushSource = "matrix";
        }
      }
    }
  }

  const densities = numbers(settings.get("filament_density"));
  const diameters = numbers(settings.get("filament_diameter"));
  const colors = (settings.get("filament_colour") ?? "").split(/[;,]/).map((v) => v.trim());
  const materials = (settings.get("filament_type") ?? "").split(/[;,]/).map((v) => v.trim());
  const area = (id: number) => Math.PI * (positive(diameters, id, 1.75) / 2) ** 2;

  const layers: PreviewLayer[] = ir.layers.map((l) => ({ z: l.z, start: -1, end: -1, seconds: 0 }));
  const motion = new Map<number, number>();
  const features = new Set<number>();

  for (let i = 0; i < count; i++) {
    const li = s.layer[i] ?? 0;
    const id = s.tool[i] ?? 0;
    const length = Math.hypot(
      (s.x1[i] ?? 0) - (s.x0[i] ?? 0),
      (s.y1[i] ?? 0) - (s.y0[i] ?? 0),
      (s.z1[i] ?? 0) - (s.z0[i] ?? 0),
    );
    const f = s.feedrate[i] ?? NaN;
    const seconds = f > 0 && Number.isFinite(length) ? (length / f) * 60 : 0;
    motion.set(id, (motion.get(id) ?? 0) + seconds);
    const layer = layers[li];
    if (layer) {
      if (layer.start < 0) layer.start = i;
      layer.end = i;
      layer.seconds += seconds;
    }
    const e = s.e[i] ?? 0;
    if (e > 0) {
      features.add(s.feature[i] ?? 0);
      if (f > 0) speed[i] = f / 60;
      if (seconds > 0) flow[i] = (e * area(id)) / seconds;
    }
  }

  let kinematic = 0;
  for (const id of new Set([...tools.keys(), ...motion.keys()])) {
    kinematic += (motion.get(id) ?? 0) + (tools.get(id)?.extraSeconds ?? 0);
  }
  const reported =
    metadata?.printEstimate?.seconds ??
    duration(settings.get("estimated printing time (normal mode)") ?? settings.get("total estimated time"));
  const totalSeconds = reported !== null && reported !== undefined && reported > 0 ? reported : kinematic;
  const scale = kinematic > 0 ? totalSeconds / kinematic : 1;

  layers.forEach((layer, i) => {
    layer.seconds = (layer.seconds + (layerExtra[i] ?? 0)) * scale;
  });
  for (let i = 0; i < count; i++) {
    const layer = layers[s.layer[i] ?? 0];
    if (layer) layerTime[i] = layer.seconds;
  }

  const filaments: FilamentStats[] = [];
  for (const [id, a] of [...tools.entries()].sort((a, b) => a[0] - b[0])) {
    const cross = area(id);
    const density = positive(densities, id, 1.24);
    const grams = (mm: number) => (mm * cross * density) / 1000;
    const estimatedMm = a.estimatedFlushVolume / cross;
    const model = grams(a.model);
    const support = grams(a.support);
    const flushed = grams(a.flushed + estimatedMm);
    const other = grams(a.other);
    const total = model + support + flushed + other;
    if (total <= 0) continue;
    const info = metadata?.filaments?.find((f) => f.slot === id);
    const rawColor = info?.color ?? colors[id] ?? "";
    const color = /^#[0-9a-f]{6}(?:[0-9a-f]{2})?$/i.test(rawColor)
      ? rawColor.slice(0, 7).toLowerCase()
      : (FILAMENT_COLORS[id % FILAMENT_COLORS.length] ?? "#e76f51");
    filaments.push({
      tool: id,
      material: info?.type ?? materials[id] ?? "",
      color,
      model,
      support,
      flushed,
      other,
      total,
      flushVolume: a.flushed * cross + a.estimatedFlushVolume,
      seconds: ((motion.get(id) ?? 0) + a.extraSeconds) * scale,
    });
    if (flushSource === "none" && a.flushed > 0) flushSource = "gcode";
  }

  const usedByLayer = new Float32Array(layers.length * filaments.length);
  filaments.forEach((f, k) => {
    const a = tools.get(f.tool);
    if (!a) return;
    const perMm = (area(f.tool) * positive(densities, f.tool, 1.24)) / 1000;
    let sum = 0;
    for (let i = 0; i < layers.length; i++) {
      sum += (a.byLayer[i] ?? 0) * perMm;
      usedByLayer[i * filaments.length + k] = sum;
    }
  });

  return {
    layers,
    usedByLayer,
    filaments,
    features: [...features].sort((a, b) => a - b),
    plates: [...(metadata?.plates?.list ?? [])],
    plate: metadata?.plates?.parsed ?? 0,
    totalSeconds,
    timeSource: reported ? "slicer" : "estimated",
    flushSource,
    assumedFilament: !settings.has("filament_density") || !settings.has("filament_diameter"),
    complete: ir.header.complete,
    ranges: {
      speed: rangeOf(speed),
      flow: rangeOf(flow),
      fan: rangeOf(fan),
      temp: rangeOf(temp),
      layerTime: rangeOf(layerTime),
    },
    channels: { flow, fan, temp, layerTime },
    layer1Gaps: layer1Gaps(ir),
  };
}

const HOUSEKEEPING = new Set<number>([
  FeatureRole.Support,
  FeatureRole.Skirt,
  FeatureRole.Brim,
  FeatureRole.Travel,
  FeatureRole.PrimeTower,
  FeatureRole.WipeTower,
  FeatureRole.Raft,
  FeatureRole.Purge,
]);

interface Island {
  segs: number[];
}

function extruded(ir: ToolpathIR, i: number): boolean {
  return ((ir.segments.kind[i] ?? 0) & MoveKind.Extrude) !== 0 && (ir.segments.e[i] ?? 0) > 0;
}

function midpoint(ir: ToolpathIR, i: number): [number, number] {
  const s = ir.segments;
  return [((s.x0[i] ?? 0) + (s.x1[i] ?? 0)) / 2, ((s.y0[i] ?? 0) + (s.y1[i] ?? 0)) / 2];
}

function distToSeg(ir: ToolpathIR, i: number, x: number, y: number): number {
  const s = ir.segments;
  const x0 = s.x0[i] ?? 0;
  const y0 = s.y0[i] ?? 0;
  const x1 = s.x1[i] ?? 0;
  const y1 = s.y1[i] ?? 0;
  const dx = x1 - x0;
  const dy = y1 - y0;
  const len = dx * dx + dy * dy;
  const t = len === 0 ? 0 : Math.max(0, Math.min(1, ((x - x0) * dx + (y - y0) * dy) / len));
  return Math.hypot(x - (x0 + t * dx), y - (y0 + t * dy));
}

/** Endpoints this close belong to the same extrusion path. */
const JOIN_MM = 0.05;
/** Walls of one body can sit about a line width apart. Wider than this is a gap. */
const WALL_MM = 0.8;

function cellKey(x: number, y: number, cell: number): string {
  return `${Math.floor(x / cell)},${Math.floor(y / cell)}`;
}

function islandsOn(ir: ToolpathIR, layer: number): Island[] {
  const s = ir.segments;
  const segs: number[] = [];
  for (let i = 0; i < s.count; i++) {
    if ((s.layer[i] ?? 0) !== layer || !extruded(ir, i)) continue;
    if (HOUSEKEEPING.has(s.feature[i] ?? 0)) continue;
    segs.push(i);
  }
  const parent = segs.map((_, n) => n);
  const find = (n: number): number => {
    let at = n;
    while (parent[at] !== at) at = parent[at] ?? at;
    parent[n] = at;
    return at;
  };
  const join = (a: number, b: number) => {
    const pa = find(a);
    const pb = find(b);
    if (pa !== pb) parent[pa] = pb;
  };
  const buckets = new Map<string, number[]>();
  segs.forEach((seg, n) => {
    for (const [x, y] of [[s.x0[seg] ?? 0, s.y0[seg] ?? 0], [s.x1[seg] ?? 0, s.y1[seg] ?? 0]] as const) {
      const key = cellKey(x, y, JOIN_MM);
      const list = buckets.get(key) ?? [];
      list.push(n);
      buckets.set(key, list);
    }
  });
  segs.forEach((seg, n) => {
    const object = s.object[seg] ?? 0;
    for (const [x, y] of [[s.x0[seg] ?? 0, s.y0[seg] ?? 0], [s.x1[seg] ?? 0, s.y1[seg] ?? 0]] as const) {
      const cx = Math.floor(x / JOIN_MM);
      const cy = Math.floor(y / JOIN_MM);
      for (let ix = cx - 1; ix <= cx + 1; ix++) {
        for (let iy = cy - 1; iy <= cy + 1; iy++) {
          for (const other of buckets.get(`${ix},${iy}`) ?? []) {
            if (other <= n) continue;
            const ib = segs[other] ?? 0;
            const otherObject = s.object[ib] ?? 0;
            if (object !== 0 && otherObject !== 0 && object !== otherObject) continue;
            const near = [[s.x0[ib] ?? 0, s.y0[ib] ?? 0], [s.x1[ib] ?? 0, s.y1[ib] ?? 0]].some(
              ([u, v]) => Math.hypot(x - (u ?? 0), y - (v ?? 0)) < JOIN_MM,
            );
            if (near) join(n, other);
          }
        }
      }
    }
  });
  const byObject = new Map<number, number>();
  segs.forEach((seg, n) => {
    const object = s.object[seg] ?? 0;
    if (object === 0) return;
    const first = byObject.get(object);
    if (first === undefined) byObject.set(object, n);
    else join(first, n);
  });
  const groups = new Map<number, Island>();
  segs.forEach((seg, n) => {
    const id = find(n);
    const island = groups.get(id) ?? { segs: [] };
    island.segs.push(seg);
    groups.set(id, island);
  });
  return mergeWalls(ir, [...groups.values()], layer);
}

function closestOn(ir: ToolpathIR, seg: number, x: number, y: number): [number, number] {
  const s = ir.segments;
  const x0 = s.x0[seg] ?? 0;
  const y0 = s.y0[seg] ?? 0;
  const x1 = s.x1[seg] ?? 0;
  const y1 = s.y1[seg] ?? 0;
  const dx = x1 - x0;
  const dy = y1 - y0;
  const len = dx * dx + dy * dy;
  const t = len === 0 ? 0 : Math.max(0, Math.min(1, ((x - x0) * dx + (y - y0) * dy) / len));
  return [x0 + t * dx, y0 + t * dy];
}

function groupDistance(ir: ToolpathIR, a: Island, b: Island): { gap: number; x: number; y: number } | null {
  let best = Infinity;
  let hitX = 0;
  let hitY = 0;
  let hit = false;
  const consider = (x: number, y: number, other: number) => {
    const [cx, cy] = closestOn(ir, other, x, y);
    const gap = Math.hypot(x - cx, y - cy);
    if (gap < best) {
      best = gap;
      hitX = (x + cx) / 2;
      hitY = (y + cy) / 2;
      hit = true;
    }
  };
  for (const seg of a.segs) {
    const s = ir.segments;
    const samples: [number, number][] = [
      [s.x0[seg] ?? 0, s.y0[seg] ?? 0],
      [s.x1[seg] ?? 0, s.y1[seg] ?? 0],
      midpoint(ir, seg),
    ];
    for (const [x, y] of samples) {
      for (const other of b.segs) consider(x, y, other);
    }
  }
  for (const seg of b.segs) {
    const s = ir.segments;
    for (const [x, y] of [[s.x0[seg] ?? 0, s.y0[seg] ?? 0], [s.x1[seg] ?? 0, s.y1[seg] ?? 0], midpoint(ir, seg)] as [number, number][]) {
      for (const other of a.segs) consider(x, y, other);
    }
  }
  if (!hit || !Number.isFinite(best)) return null;
  return { gap: best, x: hitX, y: hitY };
}

function modelFilled(ir: ToolpathIR, layer: number, x: number, y: number, reach: number): boolean {
  const s = ir.segments;
  for (let i = 0; i < s.count; i++) {
    if ((s.layer[i] ?? 0) !== layer || !extruded(ir, i)) continue;
    if (HOUSEKEEPING.has(s.feature[i] ?? 0)) continue;
    if (distToSeg(ir, i, x, y) <= reach) return true;
  }
  return false;
}

/** Join walls of one body. A gap that is open on the next layer stays two bodies. */
function mergeWalls(ir: ToolpathIR, islands: Island[], layer: number): Island[] {
  if (islands.length < 2) return islands;
  const parent = islands.map((_, n) => n);
  const find = (n: number): number => {
    let at = n;
    while (parent[at] !== at) at = parent[at] ?? at;
    parent[n] = at;
    return at;
  };
  const probe = ir.layers.length > layer + 1 ? layer + 1 : layer;
  for (let a = 0; a < islands.length; a++) {
    for (let b = a + 1; b < islands.length; b++) {
      const left = islands[a];
      const right = islands[b];
      if (!left || !right) continue;
      const near = groupDistance(ir, left, right);
      if (!near || near.gap >= WALL_MM) continue;
      if (!modelFilled(ir, probe, near.x, near.y, 0.28)) continue;
      const pa = find(a);
      const pb = find(b);
      if (pa !== pb) parent[pa] = pb;
    }
  }
  const merged = new Map<number, Island>();
  islands.forEach((island, n) => {
    const id = find(n);
    const into = merged.get(id) ?? { segs: [] };
    into.segs.push(...island.segs);
    merged.set(id, into);
  });
  return [...merged.values()];
}

function nearest(ir: ToolpathIR, island: Island, x: number, y: number): number {
  let best = Infinity;
  for (const seg of island.segs) best = Math.min(best, distToSeg(ir, seg, x, y));
  return best;
}

function betweenIslands(ir: ToolpathIR, islands: Island[], x: number, y: number): boolean {
  const hits = islands.filter((island) => nearest(ir, island, x, y) < 6);
  if (hits.length < 2) return false;
  return hits.every((island) => nearest(ir, island, x, y) > 0.25);
}

function occupied(ir: ToolpathIR, layer: number, x: number, y: number, reach: number): boolean {
  const s = ir.segments;
  for (let i = 0; i < s.count; i++) {
    if ((s.layer[i] ?? 0) !== layer || !extruded(ir, i)) continue;
    const role = s.feature[i] ?? 0;
    if (HOUSEKEEPING.has(role) && role !== FeatureRole.Brim) continue;
    if (distToSeg(ir, i, x, y) <= reach) return true;
  }
  return false;
}

function closestGap(ir: ToolpathIR, a: Island, b: Island): [number, number] | null {
  let best = Infinity;
  let at: [number, number] | null = null;
  for (const seg of a.segs) {
    const [x, y] = midpoint(ir, seg);
    for (const other of b.segs) {
      const d = distToSeg(ir, other, x, y);
      if (d < best) {
        best = d;
        const s = ir.segments;
        const x0 = s.x0[other] ?? 0;
        const y0 = s.y0[other] ?? 0;
        const x1 = s.x1[other] ?? 0;
        const y1 = s.y1[other] ?? 0;
        const dx = x1 - x0;
        const dy = y1 - y0;
        const len = dx * dx + dy * dy;
        const t = len === 0 ? 0 : Math.max(0, Math.min(1, ((x - x0) * dx + (y - y0) * dy) / len));
        at = [(x + x0 + t * dx) / 2, (y + y0 + t * dy) / 2];
      }
    }
  }
  return best < 8 ? at : null;
}

/** Brim or skirt between first-layer islands, and gaps closed on layer 1 but open on layer 2. */
export function layer1Gaps(ir: ToolpathIR): Layer1GapReport {
  const islands = islandsOn(ir, 0);
  const marks: GapMark[] = [];
  const s = ir.segments;
  if (islands.length >= 2) {
    for (let i = 0; i < s.count; i++) {
      if ((s.layer[i] ?? 0) !== 0 || !extruded(ir, i)) continue;
      const role = s.feature[i] ?? 0;
      if (role !== FeatureRole.Brim && role !== FeatureRole.Skirt) continue;
      const [x, y] = midpoint(ir, i);
      if (!betweenIslands(ir, islands, x, y)) continue;
      marks.push({ x0: s.x0[i] ?? 0, y0: s.y0[i] ?? 0, x1: s.x1[i] ?? 0, y1: s.y1[i] ?? 0, kind: "brim" });
    }
    for (let a = 0; a < islands.length; a++) {
      for (let b = a + 1; b < islands.length; b++) {
        const left = islands[a];
        const right = islands[b];
        if (!left || !right) continue;
        const gap = closestGap(ir, left, right);
        if (!gap) continue;
        if (occupied(ir, 0, gap[0], gap[1], 0.45) && !occupied(ir, 1, gap[0], gap[1], 0.6)) {
          marks.push({ x0: gap[0], y0: gap[1], x1: gap[0], y1: gap[1], kind: "closed" });
        }
      }
    }
  }
  const brimBetweenIslands = marks.filter((m) => m.kind === "brim").length;
  const closedGaps = marks.filter((m) => m.kind === "closed").length;
  const summary = islands.length < 2
    ? "Layer 1 has one piece on the bed, so there are no gaps between moving parts."
    : brimBetweenIslands + closedGaps === 0
      ? "Layer 1 gaps stay open. No brim or skirt sits between the moving parts."
      : `${brimBetweenIslands} brim or skirt ${brimBetweenIslands === 1 ? "line sits" : "lines sit"} between moving parts, and ${closedGaps} ${closedGaps === 1 ? "gap is" : "gaps are"} closed on layer 1 but open on layer 2.`;
  return { brimBetweenIslands, closedGaps, marks, summary };
}
