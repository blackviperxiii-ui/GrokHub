import { call as invoke } from "../../transport";

export type GrowthKind = "playbook" | "soul" | "openLoop" | "workflow";
export type GrowthAction = "pin" | "forget" | "wrong" | "undo";

export interface GrowthEntry {
  id: string;
  kind: GrowthKind;
  title: string;
  why: string;
  atMs: number;
  actions: GrowthAction[];
  pinned: boolean;
  diff: string[];
}

export const getGrowth = () => invoke<GrowthEntry[]>("get_growth");
export const actGrowth = (entry: GrowthEntry, action: GrowthAction) =>
  invoke<GrowthEntry[]>("growth_act", { id: entry.id, action });
