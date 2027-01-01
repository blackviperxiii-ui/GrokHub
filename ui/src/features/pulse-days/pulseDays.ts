// Pulse's day groups. The backend ranks and orders the feed; this module only
// decides which calendar day each post is shown under, from the post's own
// timestamp read in the viewer's time zone. Nothing here names a zone or an
// offset: the runtime's zone is used unless a test injects one.
import { useSyncExternalStore } from "react";
import type { PulsePost } from "../../api";

export const ACTIVE_ALERTS_LABEL = "Active alerts";
export const TODAY_LABEL = "Today";
export const YESTERDAY_LABEL = "Yesterday";
export const DATE_UNAVAILABLE_LABEL = "Date unavailable";

export type PulseDayKind = "alerts" | "today" | "day" | "undated";

/** One run of posts shown together. Groups come in display order and none is empty. */
export interface PulseDayGroup {
  kind: PulseDayKind;
  /** "alerts", "today", "undated", or the calendar date ("2026-12-28") of a `day` group. */
  key: string;
  /** "Active alerts", "Today", "Yesterday", "Sunday, Dec 27" or "Date unavailable". */
  label: string;
  /** Where the group's first post sits in `ordered`. */
  start: number;
  posts: PulsePost[];
}

export interface PulseDays {
  /** Every post of the feed exactly once, in the order the page shows them. */
  ordered: PulsePost[];
  groups: PulseDayGroup[];
}

/** A calendar date with no time or zone attached. `month` is 1 to 12. */
interface CalendarDay {
  year: number;
  month: number;
  day: number;
}

/** The largest time value a `Date` can hold. */
const MAX_DATE_MS = 8.64e15;

/** A timestamp a post can be dated by: Unix milliseconds after the epoch. */
function validTimestamp(ms: unknown): ms is number {
  return typeof ms === "number" && Number.isFinite(ms) && ms > 0 && ms <= MAX_DATE_MS;
}

/** Calendar-part formatters per injected zone; building one is the slow part. */
const partFormatters = new Map<string, Intl.DateTimeFormat>();

function partFormatter(timeZone: string): Intl.DateTimeFormat {
  let format = partFormatters.get(timeZone);
  if (!format) {
    // A fixed calendar and digits, so the parts always parse as plain numbers.
    format = new Intl.DateTimeFormat("en-US-u-ca-gregory-nu-latn", {
      timeZone,
      year: "numeric",
      month: "numeric",
      day: "numeric",
    });
    partFormatters.set(timeZone, format);
  }
  return format;
}

/** The calendar date `ms` falls on, in `timeZone` or the runtime's own zone. */
function calendarDay(ms: number, timeZone?: string): CalendarDay {
  if (timeZone === undefined) {
    const local = new Date(ms);
    return { year: local.getFullYear(), month: local.getMonth() + 1, day: local.getDate() };
  }
  const out: CalendarDay = { year: 0, month: 0, day: 0 };
  for (const part of partFormatter(timeZone).formatToParts(ms)) {
    if (part.type === "year" || part.type === "month" || part.type === "day") {
      out[part.type] = Number(part.value);
    }
  }
  return out;
}

/** Dates compare as numbers: 2026-12-29 is 20261229. */
function dayNumber({ year, month, day }: CalendarDay): number {
  return year * 10_000 + month * 100 + day;
}

function dayKey({ year, month, day }: CalendarDay): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${year}-${pad(month)}-${pad(day)}`;
}

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
    return leap ? 29 : 28;
  }
  return month === 4 || month === 6 || month === 9 || month === 11 ? 30 : 31;
}

/** One calendar date back: the 1st rolls to the month before, January 1 to the year before.
 * Never 24 hours back, which lands on the wrong date across a clock change. */
function previousDay({ year, month, day }: CalendarDay): CalendarDay {
  if (day > 1) return { year, month, day: day - 1 };
  if (month > 1) return { year, month: month - 1, day: daysInMonth(year, month - 1) };
  return { year: year - 1, month: 12, day: 31 };
}

/** "Sunday, Dec 27", with the year when it is not this year. `ms` is any instant of that day. */
function dayLabel(ms: number, withYear: boolean, timeZone?: string): string {
  // Built per call on purpose: a formatter keeps the zone it was made in, and
  // the runtime's zone can change while the app is open.
  return new Date(ms).toLocaleDateString(undefined, {
    weekday: "long",
    month: "short",
    day: "numeric",
    ...(withYear ? { year: "numeric" } : {}),
    ...(timeZone === undefined ? {} : { timeZone }),
  });
}

/** Orders a ranked feed into the day groups Pulse shows, without changing `feed`.
 *
 * - **Active alerts**: weather alerts still in force that were posted on an
 *   earlier day (or carry no usable date), so a warning is never buried.
 * - **Today**: every post dated today in the viewer's zone, in the backend's
 *   order, active alerts first. A post dated on a later day (a clock that is
 *   ahead) stays here too.
 * - **Earlier days**: one group per calendar day, newest day first, each
 *   newest post first; equal timestamps keep the backend's order.
 * - **Date unavailable**: posts whose timestamp is missing or not a date.
 *
 * `timeZone` is an IANA zone for tests; without it the runtime's zone is used. */
export function groupPulseByLocalDay(
  feed: readonly PulsePost[],
  nowMs: number,
  timeZone?: string,
): PulseDays {
  const today = calendarDay(nowMs, timeZone);
  const todayNumber = dayNumber(today);
  const yesterdayNumber = dayNumber(previousDay(today));

  const alerts: PulsePost[] = [];
  const todayAlerts: PulsePost[] = [];
  const todayRest: PulsePost[] = [];
  const undated: PulsePost[] = [];
  const earlier = new Map<number, { day: CalendarDay; posts: { post: PulsePost; index: number }[] }>();

  feed.forEach((post, index) => {
    const active = post.weatherAlertActive === true;
    if (!validTimestamp(post.createdAt)) {
      (active ? alerts : undated).push(post);
      return;
    }
    const day = calendarDay(post.createdAt, timeZone);
    const number = dayNumber(day);
    if (number >= todayNumber) {
      (active ? todayAlerts : todayRest).push(post);
    } else if (active) {
      alerts.push(post);
    } else {
      const bucket = earlier.get(number);
      if (bucket) bucket.posts.push({ post, index });
      else earlier.set(number, { day, posts: [{ post, index }] });
    }
  });

  const ordered: PulsePost[] = [];
  const groups: PulseDayGroup[] = [];
  const add = (kind: PulseDayKind, key: string, label: string, posts: PulsePost[]) => {
    if (posts.length === 0) return;
    groups.push({ kind, key, label, start: ordered.length, posts });
    ordered.push(...posts);
  };

  add("alerts", "alerts", ACTIVE_ALERTS_LABEL, alerts);
  add("today", "today", TODAY_LABEL, [...todayAlerts, ...todayRest]);
  for (const number of [...earlier.keys()].sort((a, b) => b - a)) {
    const { day, posts } = earlier.get(number)!;
    posts.sort((a, b) => b.post.createdAt - a.post.createdAt || a.index - b.index);
    const label =
      number === yesterdayNumber
        ? YESTERDAY_LABEL
        : dayLabel(posts[0].post.createdAt, day.year !== today.year, timeZone);
    add("day", dayKey(day), label, posts.map((entry) => entry.post));
  }
  add("undated", "undated", DATE_UNAVAILABLE_LABEL, undated);

  return { ordered, groups };
}

/** How many posts are dated today. */
export function pulseTodayCount(groups: readonly PulseDayGroup[]): number {
  return groups.find((group) => group.kind === "today")?.posts.length ?? 0;
}

/** A line the feed draws before the post at `at`; `at` equal to the post count means after the last post. */
export type PulseDayMarker =
  | { kind: "heading"; at: number; key: string; label: string }
  /** "That's all for today": once, before the first earlier post. */
  | { kind: "divider"; at: number }
  /** Nothing is dated today yet, though the feed has posts. */
  | { kind: "emptyToday"; at: number };

/** The headings and the day-end divider for a grouped feed, in display order.
 * A feed that is all today has none; an empty feed has none. */
export function pulseDayMarkers(groups: readonly PulseDayGroup[]): PulseDayMarker[] {
  const markers: PulseDayMarker[] = [];
  if (groups.length === 0) return markers;
  const alerts = groups.find((group) => group.kind === "alerts");
  const today = groups.find((group) => group.kind === "today");
  if (alerts) {
    markers.push({ kind: "heading", at: alerts.start, key: alerts.key, label: alerts.label });
  }
  if (today) {
    // Today needs its own heading only when the alerts section sits above it.
    if (alerts) markers.push({ kind: "heading", at: today.start, key: today.key, label: today.label });
  } else {
    markers.push({ kind: "emptyToday", at: alerts ? alerts.posts.length : 0 });
  }
  let dividerDue = today !== undefined;
  for (const group of groups) {
    if (group.kind !== "day" && group.kind !== "undated") continue;
    if (dividerDue) {
      markers.push({ kind: "divider", at: group.start });
      dividerDue = false;
    }
    markers.push({ kind: "heading", at: group.start, key: group.key, label: group.label });
  }
  return markers;
}

/** The viewer's calendar day and time zone, as of the last time either changed. */
export interface PulseClock {
  /** When this day or zone was first seen, in Unix ms. Group posts against it. */
  nowMs: number;
  /** The local date, "2026-12-29". */
  day: string;
  /** The runtime's IANA zone, empty when it can't be read. */
  zone: string;
}

let clock: PulseClock | null = null;
const clockListeners = new Set<() => void>();
let midnightTimer: ReturnType<typeof setTimeout> | undefined;

function runtimeZone(): string {
  try {
    return new Intl.DateTimeFormat().resolvedOptions().timeZone ?? "";
  } catch {
    return "";
  }
}

/** Reads the clock; true when the local date or the zone is not what `clock` holds. */
function refreshClock(): boolean {
  const nowMs = Date.now();
  const day = dayKey(calendarDay(nowMs));
  const zone = runtimeZone();
  if (clock && clock.day === day && clock.zone === zone) return false;
  clock = { nowMs, day, zone };
  return true;
}

function armMidnight() {
  if (midnightTimer !== undefined) clearTimeout(midnightTimer);
  const now = new Date();
  // The calendar's next midnight, so a 23- or 25-hour day is handled by the runtime.
  const next = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
  midnightTimer = setTimeout(
    () => {
      midnightTimer = undefined;
      recheckPulseClock();
      // A timer that fires a moment early finds the same day; wait out the rest.
      if (clockListeners.size > 0 && midnightTimer === undefined) armMidnight();
    },
    Math.max(next.getTime() - now.getTime(), 1),
  );
}

/** Looks at the clock again and regroups every open Pulse view when the local
 * date or the time zone changed. Safe to call often: an unchanged clock tells
 * no one. Returns whether it changed. */
export function recheckPulseClock(): boolean {
  if (!refreshClock()) return false;
  if (clockListeners.size > 0) armMidnight();
  for (const listener of [...clockListeners]) listener();
  return true;
}

function onClockVisibility() {
  if (document.visibilityState !== "hidden") recheckPulseClock();
}

function subscribeClock(listener: () => void): () => void {
  clockListeners.add(listener);
  if (clockListeners.size === 1) {
    refreshClock();
    armMidnight();
    // Sleep, a hidden window and travel all end with one of these.
    window.addEventListener("focus", recheckPulseClock);
    document.addEventListener("visibilitychange", onClockVisibility);
  }
  return () => {
    clockListeners.delete(listener);
    if (clockListeners.size > 0) return;
    if (midnightTimer !== undefined) clearTimeout(midnightTimer);
    midnightTimer = undefined;
    window.removeEventListener("focus", recheckPulseClock);
    document.removeEventListener("visibilitychange", onClockVisibility);
  };
}

function readClock(): PulseClock {
  // With no view watching, nothing keeps the clock current: read it now.
  if (clock === null || clockListeners.size === 0) refreshClock();
  return clock!;
}

/** The viewer's current day and zone. The component renders again at local
 * midnight, when the window regains focus or shows again on a new day, and
 * whenever `recheckPulseClock` finds a change. One timer serves every caller. */
export function usePulseClock(): PulseClock {
  return useSyncExternalStore(subscribeClock, readClock, readClock);
}
