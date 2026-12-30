import { useCallback, useSyncExternalStore } from "react";
import type { Mission, MissionStep, PlanMeta, StepStatus, TodoWire } from "../../api";

export interface PlanSnapshot {
  conversationId: string;
  planId: string;
  runId: string;
  todos: TodoWire[];
  revision: number;
  meta: PlanMeta | null;
  dismissed: boolean;
}

const snapshots = new Map<string, PlanSnapshot>();
const pollSeqs = new Map<string, number>();
const liveSeqs = new Map<string, number>();
const dismissedPlanIds = new Map<string, Set<string>>();
const listeners = new Set<() => void>();

function notify() {
  for (const fn of listeners) fn();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Deduplicate rows by stable `id`, keeping each row's position while letting
 * the latest entry win if duplicate IDs arrive in one snapshot. */
export function dedupeTodos(todos: readonly TodoWire[]): TodoWire[] {
  const indexById = new Map<string, number>();
  const out: TodoWire[] = [];
  for (const todo of todos) {
    const id = todo.id?.trim();
    if (!id) {
      out.push(todo);
      continue;
    }
    const existing = indexById.get(id);
    if (existing !== undefined) {
      out[existing] = todo;
    } else {
      indexById.set(id, out.length);
      out.push(todo);
    }
  }
  return out;
}

/** Stable identifier for a plan snapshot compatible with PR #3593's `PlanMeta`. */
export function planKeyFor(
  conversationId: string,
  todos: readonly TodoWire[],
  meta?: PlanMeta | null,
): string {
  if (meta?.planId) return meta.planId;
  return `${conversationId}:${todos.map((t) => t.id).join("|")}`;
}

function isWork(todos: readonly TodoWire[]): boolean {
  return todos.some((t) => Boolean(t.worker || t.order || t.verification));
}

function visibleRows(todos: readonly TodoWire[]): TodoWire[] {
  const deduped = dedupeTodos(todos);
  const work = isWork(deduped);
  return work ? deduped : deduped.filter((t) => t.status !== "cancelled");
}

function isDismissedId(conversationId: string, planId: string): boolean {
  return dismissedPlanIds.get(conversationId)?.has(planId) ?? false;
}

function recordDismissedId(conversationId: string, planId: string) {
  let set = dismissedPlanIds.get(conversationId);
  if (!set) {
    set = new Set();
    dismissedPlanIds.set(conversationId, set);
  }
  set.add(planId);
}

function isUserVisibleOrigin(meta?: PlanMeta | null): boolean {
  if (!meta) return true;
  return meta.origin === "user";
}

function nextLiveSeq(conversationId: string): number {
  const next = (liveSeqs.get(conversationId) ?? 0) + 1;
  liveSeqs.set(conversationId, next);
  return next;
}

/** Advance the poll counter before issuing a background queue/plan fetch. */
export function beginPlanPoll(conversationId: string): number {
  const next = (pollSeqs.get(conversationId) ?? 0) + 1;
  pollSeqs.set(conversationId, next);
  return liveSeqs.get(conversationId) ?? 0;
}

/** Publish a live `todos` event into the shared store for `conversationId`. */
export function publishLiveTodos(
  conversationId: string,
  todos: readonly TodoWire[],
  meta?: PlanMeta | null,
): void {
  if (!conversationId) return;
  if (!isUserVisibleOrigin(meta)) return;
  if (meta && meta.conversationId && meta.conversationId !== conversationId) return;
  if (meta && (meta.state === "retired" || meta.state === "dismissed")) {
    recordDismissedId(conversationId, meta.planId);
    const current = snapshots.get(conversationId);
    if (current && current.planId === meta.planId) {
      snapshots.set(conversationId, {
        ...current,
        revision: Math.max(current.revision + 1, meta.revision),
        meta: { ...meta, state: meta.state },
        dismissed: true,
      });
      nextLiveSeq(conversationId);
      notify();
    }
    return;
  }
  const deduped = dedupeTodos(todos);
  const current = snapshots.get(conversationId);
  const planId = planKeyFor(conversationId, deduped, meta);
  // Late events targeting an already-dismissed plan cannot revive it.
  if (meta?.planId && isDismissedId(conversationId, meta.planId)) return;
  if (current && current.dismissed && current.planId === planId) {
    const hasOpen = deduped.some((t) => t.status === "pending" || t.status === "in_progress");
    if (!hasOpen) return;
  }
  if (meta && current?.meta && meta.revision < current.meta.revision && meta.planId === current.planId) {
    return;
  }
  const revision = Math.max((current?.revision ?? 0) + 1, meta?.revision ?? 0);
  const nextMeta: PlanMeta | null = meta
    ? { ...meta, revision }
    : current?.meta && current.planId === planId
      ? { ...current.meta, revision, updatedMs: Date.now() }
      : null;
  snapshots.set(conversationId, {
    conversationId,
    planId,
    runId: meta?.activeRunId || meta?.runId || current?.runId || "",
    todos: deduped,
    revision,
    meta: nextMeta,
    dismissed: false,
  });
  nextLiveSeq(conversationId);
  notify();
}

/** Publish a polled queue snapshot if no newer live or manual update superseded it. */
export function publishPolledTodos(
  conversationId: string,
  todos: readonly TodoWire[],
  pollToken: number,
  meta?: PlanMeta | null,
): void {
  if (!conversationId) return;
  if (!isUserVisibleOrigin(meta)) return;
  if (meta && meta.conversationId && meta.conversationId !== conversationId) return;
  const currentLive = liveSeqs.get(conversationId) ?? 0;
  // Drop stale polls that started before a live event or manual toggle landed.
  if (pollToken < currentLive) return;
  const current = snapshots.get(conversationId);
  if (meta && current?.meta && meta.revision < current.meta.revision) return;
  const deduped = dedupeTodos(todos);
  // Fresh empty poll with no backing user plan clears any prior chat plan snapshot.
  if (!meta && deduped.length === 0) {
    if (current) {
      snapshots.delete(conversationId);
      notify();
    }
    return;
  }
  const planId = planKeyFor(conversationId, deduped, meta);
  if (meta?.planId && isDismissedId(conversationId, meta.planId)) return;
  const dismissed = Boolean(current?.dismissed && current.planId === planId);
  if (dismissed && deduped.every((t) => t.status === "completed")) return;
  const revision = Math.max(current?.revision ?? 0, meta?.revision ?? 0);
  snapshots.set(conversationId, {
    conversationId,
    planId,
    runId: meta?.activeRunId || meta?.runId || current?.runId || "",
    todos: deduped,
    revision: current ? revision : Math.max(1, revision),
    meta: meta ?? (current?.planId === planId ? current.meta : null),
    dismissed: false,
  });
  notify();
}

/** Publish an explicit user checkbox toggle immediately into the shared store. */
export function publishManualToggle(conversationId: string, todos: readonly TodoWire[]): void {
  if (!conversationId) return;
  const deduped = dedupeTodos(todos);
  const current = snapshots.get(conversationId);
  const planId = planKeyFor(conversationId, deduped, current?.meta);
  const revision = (current?.revision ?? 0) + 1;
  const nextMeta: PlanMeta | null = current?.meta
    ? { ...current.meta, revision, updatedMs: Date.now() }
    : null;
  snapshots.set(conversationId, {
    conversationId,
    planId,
    runId: current?.runId ?? "",
    todos: deduped,
    revision,
    meta: nextMeta,
    dismissed: false,
  });
  nextLiveSeq(conversationId);
  notify();
}

/** Dismiss a completed plan so Plan and Objectives hide together and late
 * events for that `planId` cannot revive it. */
export function dismissPlan(conversationId: string, planId?: string, meta?: PlanMeta | null): void {
  if (!conversationId) return;
  const current = snapshots.get(conversationId);
  const id = meta?.planId || planId || current?.planId;
  if (id) recordDismissedId(conversationId, id);
  if (current || meta) {
    const revision = Math.max((current?.revision ?? 0) + 1, meta?.revision ?? 0);
    snapshots.set(conversationId, {
      conversationId,
      planId: id || "",
      runId: meta?.activeRunId || meta?.runId || current?.runId || "",
      todos: current?.todos ?? [],
      revision,
      meta: meta
        ? { ...meta, state: "dismissed", revision }
        : current?.meta
          ? { ...current.meta, state: "dismissed", revision }
          : null,
      dismissed: true,
    });
    nextLiveSeq(conversationId);
    notify();
  }
}

export function getPlanSnapshot(conversationId?: string): PlanSnapshot | null {
  if (!conversationId) return null;
  return snapshots.get(conversationId) ?? null;
}

/** Subscribe to the single shared plan snapshot for `conversationId`. */
export function usePlanSnapshot(conversationId?: string): PlanSnapshot | null {
  const getSnapshot = useCallback(() => getPlanSnapshot(conversationId), [conversationId]);
  return useSyncExternalStore(subscribe, getSnapshot, () => null);
}

function todoStatusToStepStatus(status: string, accepted: boolean): StepStatus {
  const s = status.trim().toLowerCase();
  if (s === "completed") return accepted ? "verified" : "unverified";
  if (s === "in_progress") return "attempted";
  if (s === "cancelled") return "cancelled";
  return "planned";
}

/** Derive Objectives' mission projection from the shared `PlanSnapshot` so Plan,
 * Plan pill, ChatSide/ChatLeft Objectives, and Objectives page stay in lockstep. */
export function mergeMissionWithPlan(
  mission: Mission | null,
  snapshot: PlanSnapshot | null,
  conversationId?: string,
): Mission | null {
  if (!snapshot || (conversationId !== undefined && snapshot.conversationId !== conversationId)) {
    return mission;
  }
  if (snapshot.dismissed) {
    return null;
  }
  const deduped = dedupeTodos(snapshot.todos);
  if (deduped.length === 0) {
    if (!mission) return null;
    if (mission.conversationId === snapshot.conversationId) return null;
    return mission;
  }
  const accepted = Boolean(mission && mission.conversationId === snapshot.conversationId && mission.accepted);
  const steps: MissionStep[] = deduped.map((t) => ({
    id: t.id,
    text: t.content,
    status: todoStatusToStepStatus(t.status, accepted),
  }));
  const counted = visibleRows(deduped);
  const done = counted.filter((t) => t.status === "completed").length;
  const total = counted.length;
  const hasOpen = counted.some((t) => t.status !== "completed" && t.status !== "cancelled");
  const allDone = total > 0 && done === total;
  const baseTitle =
    mission && mission.conversationId === snapshot.conversationId ? mission.title : "";
  const status = allDone ? (accepted ? "done" : "active") : mission?.status && mission.status !== "done" ? mission.status : "active";
  return {
    conversationId: snapshot.conversationId,
    title: baseTitle,
    status,
    steps,
    done,
    total,
    canAccept: total > 0 && !hasOpen && !accepted,
    accepted,
    planRevision: snapshot.revision,
  };
}

/** Test-only helper to isolate shared store state between test cases. */
export function resetPlanStore(): void {
  snapshots.clear();
  pollSeqs.clear();
  liveSeqs.clear();
  dismissedPlanIds.clear();
  notify();
}
