import type { Vec3 } from "./plateApi";
import type { ModelPose } from "./ViewportScene";

export const MAX_PLATE_MODELS = 64;
export const RESTING: ModelPose = { rx: 0, ry: 0, rz: 0 };

export interface PlateItem {
  locked?: boolean;
  id: number;
  model: string;
  pose: ModelPose;
  /** From 1. Null keeps what the file says, or the first filament. */
  filament: number | null;
}

export interface PlateState {
  items: PlateItem[];
  selected: number | null;
  nextId: number;
}

export type PlateAction =
  | { type: "add"; model: string; pose?: ModelPose }
  | { type: "duplicate"; id: number; pose: ModelPose }
  | { type: "remove"; id: number }
  | { type: "select"; id: number }
  | { type: "pose"; id: number; pose: ModelPose }
  | { type: "arrange"; poses: ReadonlyMap<number, ModelPose> }
  | { type: "filament"; id: number; filament: number | null }
  | { type: "filament-removed"; filament: number }
  | { type: "clear-filaments" }
  | { type: "reset"; model: string };

export function startPlate(model: string, pose: ModelPose = RESTING): PlateState {
  return { items: [{ id: 1, model, pose, filament: null }], selected: 1, nextId: 2 };
}

function edit(state: PlateState, id: number, change: (item: PlateItem) => PlateItem): PlateState {
  return { ...state, items: state.items.map((item) => (item.id === id ? change(item) : item)) };
}

function insert(state: PlateState, item: Omit<PlateItem, "id">): PlateState {
  if (state.items.length >= MAX_PLATE_MODELS) return state;
  const id = state.nextId;
  return { items: [...state.items, { ...item, id }], selected: id, nextId: id + 1 };
}

export function plateReducer(state: PlateState, action: PlateAction): PlateState {
  switch (action.type) {
    case "add":
      return insert(state, { model: action.model, pose: action.pose ?? RESTING, filament: null });
    case "duplicate": {
      const item = state.items.find((i) => i.id === action.id);
      return item ? insert(state, { ...item, pose: action.pose }) : state;
    }
    case "remove": {
      const at = state.items.findIndex((i) => i.id === action.id);
      if (at < 0) return state;
      const items = state.items.filter((i) => i.id !== action.id);
      const selected = state.selected === action.id ? (items[Math.min(at, items.length - 1)]?.id ?? null) : state.selected;
      return { ...state, items, selected };
    }
    case "select":
      return state.items.some((i) => i.id === action.id) ? { ...state, selected: action.id } : state;
    case "pose":
      return edit(state, action.id, (item) => ({ ...item, pose: action.pose }));
    case "arrange":
      return { ...state, items: state.items.map((item) => ({ ...item, pose: action.poses.get(item.id) ?? item.pose })) };
    case "filament":
      return edit(state, action.id, (item) => ({ ...item, filament: action.filament }));
    case "filament-removed":
      return {
        ...state,
        items: state.items.map((item) => {
          if (item.filament === null || item.filament < action.filament) return item;
          return { ...item, filament: item.filament === action.filament ? null : item.filament - 1 };
        }),
      };
    case "clear-filaments":
      return { ...state, items: state.items.map((item) => ({ ...item, filament: null })) };
    case "reset":
      return startPlate(action.model);
    default: {
      const never: never = action;
      return never;
    }
  }
}

export function isResting(pose: ModelPose): boolean {
  const offset: Vec3 = pose.offset ?? [0, 0, 0];
  const scale: Vec3 = pose.scale ?? [1, 1, 1];
  return pose.rx === 0 && pose.ry === 0 && pose.rz === 0 && !pose.dropToBed
    && offset.every((v) => v === 0) && scale.every((v) => v === 1);
}

/** Whether the slicer has to be told where things stand. An untouched single
 * model keeps the slicer's own placing, which also keeps a file's plates. */
export function needsLayout(state: PlateState): boolean {
  if (state.items.length !== 1) return true;
  const [only] = state.items;
  return !isResting(only.pose) || only.filament !== null;
}

export function moved(pose: ModelPose, dx: number, dy: number): ModelPose {
  const [x, y, z] = pose.offset ?? [0, 0, 0];
  return { ...pose, offset: [x + dx, y + dy, z] };
}

export function turned(pose: ModelPose, axis: "rx" | "ry" | "rz", degrees: number): ModelPose {
  return { ...pose, [axis]: (degrees * Math.PI) / 180 };
}

export function scaled(pose: ModelPose, factor: number): ModelPose {
  return { ...pose, scale: [factor, factor, factor] };
}
