// Automations → Routines: saved routines and their runs (src-tauri/src/routines_page.rs).
import { call } from "./transport";
import type { RunResult } from "./features/api-types/apiTypes";

export type RoutineConsent = "read_only" | "allowed" | "edited" | "not_allowed";

/** A fix from a repair that kept working, ready to apply. */
export interface RoutineFix {
  step: string;
  /** The step's arguments now and with the fix, as JSON. */
  before: string;
  after: string;
  /** Runs the repair worked in. */
  seen: number;
}

export interface RoutineRow {
  name: string;
  about: string;
  /** `daily 09:00`, `webhook deploys`, `new *.csv in /home/user/in`, `chat`. */
  triggers: string[];
  steps: number;
  /** The steps that change something, as `id: tool`. */
  changes: string[];
  /** The same steps with their arguments, as `id: tool {...}`: what Allow shows. */
  changeDetails: string[];
  /** The routine as listed; Allow sends it back, so a routine edited since isn't allowed. */
  hash: string | null;
  /** Null when the routine doesn't load; `problems` says why. */
  consent: RoutineConsent | null;
  on: boolean;
  runs: number;
  modelCalls: number;
  lastAtMs: number | null;
  lastOk: boolean | null;
  lastLine: string | null;
  problems: string[];
  fix: RoutineFix | null;
  ownerDeviceId?: string | null;
  ownerDeviceName?: string | null;
  /** True when this device owns the routine or no owner is set yet. */
  runsHere?: boolean;
  /** True when this device claimed ownership and is waiting for the owner. */
  ownershipPending?: boolean;
  /** Set on a read-only copy of a job that lives on another computer. */
  remoteKind?: "routine" | "automation";
  remoteId?: string;
}

export const listRoutines = () => call<RoutineRow[]>("list_routines");
export const setRoutineOn = (name: string, on: boolean) => call<RoutineRow[]>("set_routine_on", { name, on });
export const allowRoutine = (name: string, hash: string) => call<RoutineRow[]>("allow_routine", { name, hash });
export const revokeRoutine = (name: string) => call<RoutineRow[]>("revoke_routine", { name });
export const undoRoutine = (name: string) => call<string>("undo_routine", { name });
export const runRoutineNow = (name: string) => call<RunResult>("run_routine_now", { name });
export const applyRoutineFix = (name: string) => call<string>("apply_routine_fix", { name });
export const dismissRoutineFix = (name: string) => call<RoutineRow[]>("dismiss_routine_fix", { name });
export const claimRoutineOwnership = (name: string) => call<number>("claim_routine_ownership", { name });
