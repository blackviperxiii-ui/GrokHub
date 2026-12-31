// A Print Lab alert from the desktop (`PrintNotice` in
// src-tauri/src/print_lab/notice.rs): a printer poll's finished, failed,
// paused or out-of-filament, or the vision failure guard's alert. App puts
// each one in the bell and the toasts; the desktop sends the OS notification.
import type { NoticeAction, NoticeKind, NoticeOptions } from "../../notices";
import { subscribe, type UnlistenFn } from "../../transport";

export const PRINT_NOTICE_EVENT = "print-lab://notice";

export type PrintAlert =
  | "failed"
  | "vision"
  | "filament"
  | "finished"
  | "paused"
  | "bedCooled"
  | "lowFilament";

export interface PrintLabNotice {
  /** One alert, one key. */
  key: string;
  alert: PrintAlert;
  priority: "critical" | "high";
  /** The printer's name; empty when it has none. */
  printer: string;
  title: string;
  body: string;
}

const ALERTS: readonly string[] = [
  "failed",
  "vision",
  "filament",
  "finished",
  "paused",
  "bedCooled",
  "lowFilament",
];

/** Reads the desktop's payload; anything else is no notice. */
export function parsePrintNotice(payload: unknown): PrintLabNotice | null {
  if (typeof payload !== "object" || payload === null) return null;
  const { key, alert, priority, printer, title, body } = payload as Record<string, unknown>;
  if (typeof key !== "string" || typeof title !== "string" || !title) return null;
  if (typeof alert !== "string" || !ALERTS.includes(alert)) return null;
  return {
    key,
    alert: alert as PrintAlert,
    priority: priority === "critical" ? "critical" : "high",
    printer: typeof printer === "string" ? printer : "",
    title,
    body: typeof body === "string" ? body : "",
  };
}

/** The bell entry and toast for one alert. */
export function printNoticeEntry(notice: PrintLabNotice): {
  kind: NoticeKind;
  text: string;
  action: NoticeAction;
  extras: Pick<NoticeOptions, "priority" | "category" | "title">;
} {
  const kind: NoticeKind =
    notice.priority === "critical"
      ? "error"
      : notice.alert === "finished" || notice.alert === "bedCooled"
        ? "success"
        : "info";
  return {
    kind,
    text: notice.body || notice.title,
    action: {
      kind: "printLab",
      label: "Open Print Lab",
      ...(notice.printer ? { printer: notice.printer } : {}),
    },
    extras: {
      priority: notice.priority,
      category: "printLab",
      ...(notice.body ? { title: notice.title } : {}),
    },
  };
}

export function onPrintLabNotice(handler: (notice: PrintLabNotice) => void): Promise<UnlistenFn> {
  return subscribe<unknown>(PRINT_NOTICE_EVENT, (payload) => {
    const notice = parsePrintNotice(payload);
    if (notice) handler(notice);
  });
}
