// Single source of truth for top-level views: ids, labels, capability gating,
// tab/palette order, dock eligibility, and lazy page loaders.
import type { Capabilities } from "../../api";

export type View =
  | "home"
  | "objectives"
  | "chat"
  | "code"
  | "command"
  | "history"
  | "pulse"
  | "journal"
  | "meetings"
  | "automations"
  | "agents"
  | "team"
  | "memory"
  | "skills"
  | "connectors"
  | "marketplace"
  | "settings"
  | "library"
  | "mods"
  | "workboard"
  | "devices"
  | "fleet"
  | "updates";

interface ViewSpec {
  readonly label: string;
  readonly inTabOrder: boolean;
  readonly visible: (caps: Capabilities) => boolean;
}

const always = () => true;
const desktopOnly = (caps: Capabilities) => !caps.remote;

// Ordered in `pageViews(caps)` order: primary tabs plus `objectives` after
// `home`, `command` after `code`, and `updates` right before `settings`.
const VIEW_SPECS = {
  home: { label: "Home", inTabOrder: true, visible: always },
  objectives: { label: "Objectives", inTabOrder: false, visible: always },
  chat: { label: "Chat", inTabOrder: true, visible: always },
  code: { label: "Code", inTabOrder: true, visible: (caps) => Boolean(caps.code && !caps.remote) },
  command: { label: "Command line", inTabOrder: false, visible: (caps) => Boolean(caps.code && !caps.remote) },
  history: { label: "History", inTabOrder: true, visible: desktopOnly },
  pulse: { label: "Pulse", inTabOrder: true, visible: (caps) => caps.pulse },
  journal: { label: "Journal", inTabOrder: true, visible: desktopOnly },
  meetings: { label: "Meetings", inTabOrder: true, visible: desktopOnly },
  automations: { label: "Automations", inTabOrder: true, visible: always },
  agents: { label: "Running now", inTabOrder: true, visible: always },
  team: { label: "Agents", inTabOrder: true, visible: desktopOnly },
  memory: { label: "Personal", inTabOrder: true, visible: always },
  skills: { label: "Skills", inTabOrder: true, visible: always },
  connectors: { label: "Connectors", inTabOrder: true, visible: always },
  marketplace: { label: "Marketplace", inTabOrder: true, visible: (caps) => caps.plugins },
  workboard: { label: "Workboard", inTabOrder: true, visible: always },
  devices: { label: "Devices", inTabOrder: true, visible: (caps) => Boolean(caps.webAccess && !caps.remote) },
  fleet: { label: "Fleet", inTabOrder: true, visible: (caps) => Boolean(caps.webAccess && !caps.remote) },
  library: { label: "Library", inTabOrder: true, visible: (caps) => Boolean(caps.library) },
  mods: { label: "Mods", inTabOrder: true, visible: (caps) => Boolean(caps.mods && !caps.remote) },
  updates: { label: "Updates & Drivers", inTabOrder: false, visible: desktopOnly },
  settings: { label: "Settings", inTabOrder: true, visible: always },
} as const satisfies Record<View, ViewSpec>;

export const VIEW_ORDER = Object.keys(VIEW_SPECS) as readonly View[];

export const VIEW_LABELS: Record<View, string> = Object.fromEntries(
  VIEW_ORDER.map((view) => [view, VIEW_SPECS[view].label]),
) as Record<View, string>;

/** The pages the dock holds: the cabin's main pages, in cabin order. */
export const DOCKABLE: View[] = ["chat", "automations", "skills", "workboard", "pulse"];

const DOCKABLE_SET: ReadonlySet<View> = new Set(DOCKABLE);

export function isDockable(page: View): boolean {
  return DOCKABLE_SET.has(page);
}

export const NON_DOCKABLE_VIEWS: readonly View[] = VIEW_ORDER.filter((view) => !DOCKABLE_SET.has(view));

/** The pages this platform shows, in tab order. Code, History and the journal
 * are this computer's files, so the web app leaves them on the desktop (a
 * browser sees only the chats it started); Devices is about this computer's
 * Web access, so only a desktop that has it shows it, and Fleet (the computers
 * that joined this one) sits beside it. */
export function views(caps: Capabilities): View[] {
  return VIEW_ORDER.filter((view) => VIEW_SPECS[view].inTabOrder && VIEW_SPECS[view].visible(caps));
}

/** Every page the palette opens: the tabs, Objectives right after Home, the
 * Command line right after Code, and Updates & Drivers (this computer's
 * drivers, so not in the web app) right before Settings. Home's tiles open
 * Objectives and Updates & Drivers too. */
export function pageViews(caps: Capabilities): View[] {
  return VIEW_ORDER.filter((view) => VIEW_SPECS[view].visible(caps));
}

/** Whether this app has `view` to open. */
export function hasPage(caps: Capabilities, view: View): boolean {
  return VIEW_SPECS[view].visible(caps);
}

/** Dockable pages available for the given platform capabilities. */
export function dockableViews(caps: Capabilities): View[] {
  return DOCKABLE.filter((page) => hasPage(caps, page));
}

// Chat and Automations stay mounted, so they load up front. The other screens
// load the first time they open, and again in the background once the app is
// idle so that first click does not wait on the network or disk.
export const VIEW_LOADERS = {
  agents: () => import("../../Agents").then((m) => ({ default: m.Agents })),
  code: () => import("../../Code").then((m) => ({ default: m.Code })),
  command: () => import("../../CommandBox").then((m) => ({ default: m.CommandBox })),
  connectors: () => import("../../Connectors").then((m) => ({ default: m.Connectors })),
  marketplace: () => import("../../Marketplace").then((m) => ({ default: m.Marketplace })),
  devices: () => import("../../Devices").then((m) => ({ default: m.Devices })),
  fleet: () => import("../../Fleet").then((m) => ({ default: m.Fleet })),
  journal: () => import("../../Journal").then((m) => ({ default: m.Journal })),
  meetings: () => import("../../Meetings").then((m) => ({ default: m.Meetings })),
  workboard: () => import("../../Workboard").then((m) => ({ default: m.Workboard })),
  history: () => import("../../History").then((m) => ({ default: m.History })),
  home: () => import("../../Home").then((m) => ({ default: m.Home })),
  library: () => import("../../Library").then((m) => ({ default: m.Library })),
  memory: () => import("../../Memory").then((m) => ({ default: m.Memory })),
  mods: () => import("../../Mods").then((m) => ({ default: m.Mods })),
  objectives: () => import("../../Objectives").then((m) => ({ default: m.Objectives })),
  skills: () => import("../../Skills").then((m) => ({ default: m.Skills })),
  team: () => import("../../Team").then((m) => ({ default: m.Team })),
  pulse: () => import("../../Pulse").then((m) => ({ default: m.Pulse })),
  settings: () => import("../../Settings").then((m) => ({ default: m.Settings })),
  updates: () => import("../../UpdatesDrivers").then((m) => ({ default: m.UpdatesDrivers })),
} as const;

const preloaded = new Set<View>();

/** Warm a lazy view chunk once on hover/focus intent so clicking feels instant. */
export function preloadView(view: View): void {
  if (preloaded.has(view)) return;
  const load = (VIEW_LOADERS as Partial<Record<View, () => Promise<unknown>>>)[view];
  if (!load) return;
  preloaded.add(view);
  void load().catch(() => {
    preloaded.delete(view);
  });
}

export function preloadViews(): void {
  preloadView("home");
}

/** Test-only reset for the module-level preloaded set. */
export function resetPreloadedViewsForTest(): void {
  preloaded.clear();
}
