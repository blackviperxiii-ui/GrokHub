import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PulsePost } from "../../api";
import {
  ACTIVE_ALERTS_LABEL,
  DATE_UNAVAILABLE_LABEL,
  TODAY_LABEL,
  YESTERDAY_LABEL,
  groupPulseByLocalDay,
  pulseDayMarkers,
  pulseTodayCount,
  recheckPulseClock,
  usePulseClock,
  type PulseDays,
} from "./pulseDays";

// Time zones are named in this file only: production code reads the runtime's.
const CHICAGO = "America/Chicago";
const TOKYO = "Asia/Tokyo";
const KOLKATA = "Asia/Kolkata";
const LOS_ANGELES = "America/Los_Angeles";

const ms = (iso: string) => Date.parse(iso);

function post(id: string, createdAt: number, over: Partial<PulsePost> = {}): PulsePost {
  return {
    id,
    source: "Rust Blog",
    title: id,
    summary: "",
    because: "",
    icon: "",
    why: "",
    images: [],
    createdAt,
    ago: "",
    link: "",
    model: "",
    loved: false,
    verdict: null,
    more: "",
    items: [],
    chips: [],
    snooze: false,
    delete: false,
    save: false,
    saved: false,
    ...over,
  };
}

/** The groups as `label: id id id` lines, which is how the page reads. */
function read(days: PulseDays): string[] {
  return days.groups.map((g) => `${g.label}: ${g.posts.map((p) => p.id).join(" ")}`);
}

function ids(days: PulseDays): string[] {
  return days.ordered.map((p) => p.id);
}

// Dec 29, 2026 in Chicago is UTC-6, so the local day runs 06:00Z to 06:00Z.
const NOW_1029PM_CT = ms("2026-12-30T04:29:00Z");
const DEC29_CT = [
  post("midnight", ms("2026-12-29T06:00:00.000Z")), // 12:00:00 AM CT
  post("5:59pm", ms("2026-12-29T23:59:00Z")),
  post("6:00pm", ms("2026-12-30T00:00:00Z")), // UTC midnight
  post("6:01pm", ms("2026-12-30T00:01:00Z")),
  post("10:28pm", ms("2026-12-30T04:28:00Z")),
];
const LAST_MS_OF_DEC28_CT = post("11:59:59.999pm", ms("2026-12-29T05:59:59.999Z"));

describe("groupPulseByLocalDay in an injected zone", () => {
  it("keeps every post of the local day in Today at 10:29 PM Central, and the last ms before midnight in Yesterday", () => {
    const days = groupPulseByLocalDay([...DEC29_CT, LAST_MS_OF_DEC28_CT], NOW_1029PM_CT, CHICAGO);
    expect(read(days)).toEqual([
      "Today: midnight 5:59pm 6:00pm 6:01pm 10:28pm",
      "Yesterday: 11:59:59.999pm",
    ]);
    expect(days.groups.map((g) => [g.kind, g.key, g.start])).toEqual([
      ["today", "today", 0],
      ["day", "2026-12-28", 5],
    ]);
    expect(pulseTodayCount(days.groups)).toBe(5);
  });

  it("groups the same either side of UTC midnight on one local day", () => {
    const feed = [...DEC29_CT.slice(0, 2), LAST_MS_OF_DEC28_CT];
    const before6pm = groupPulseByLocalDay(feed, ms("2026-12-29T23:30:00Z"), CHICAGO);
    const after6pm = groupPulseByLocalDay(feed, ms("2026-12-30T00:30:00Z"), CHICAGO);
    expect(read(before6pm)).toEqual(["Today: midnight 5:59pm", "Yesterday: 11:59:59.999pm"]);
    expect(read(after6pm)).toEqual(read(before6pm));
  });

  it("moves the whole day to Yesterday at local midnight, with a post at that instant in Today", () => {
    const midnight = ms("2026-12-30T06:00:00.000Z");
    const feed = [...DEC29_CT, LAST_MS_OF_DEC28_CT, post("new day", midnight)];
    const oneMsBefore = groupPulseByLocalDay(feed, midnight - 1, CHICAGO);
    // A timestamp one ms ahead of the clock is clock skew: it stays in Today.
    expect(read(oneMsBefore)).toEqual([
      "Today: midnight 5:59pm 6:00pm 6:01pm 10:28pm new day",
      "Yesterday: 11:59:59.999pm",
    ]);
    const atMidnight = groupPulseByLocalDay(feed, midnight, CHICAGO);
    expect(read(atMidnight)).toEqual([
      "Today: new day",
      "Yesterday: 10:28pm 6:01pm 6:00pm 5:59pm midnight",
      "Monday, Dec 28: 11:59:59.999pm",
    ]);
  });

  it("puts 23:59:59.999 and 00:00:00.000 in different groups", () => {
    const midnight = ms("2026-12-29T06:00:00.000Z");
    const days = groupPulseByLocalDay(
      [post("before", midnight - 1), post("at", midnight)],
      NOW_1029PM_CT,
      CHICAGO,
    );
    expect(read(days)).toEqual(["Today: at", "Yesterday: before"]);
  });

  it("groups the same instants by each viewer's own calendar", () => {
    const feed = [
      post("a", ms("2026-12-28T12:00:00Z")),
      post("b", ms("2026-12-29T02:00:00Z")),
      post("c", ms("2026-12-29T07:00:00Z")),
      post("d", ms("2026-12-29T16:00:00Z")),
      post("e", ms("2026-12-29T20:00:00Z")),
      post("f", ms("2026-12-30T03:00:00Z")),
    ];
    const at = (zone: string) => read(groupPulseByLocalDay(feed, NOW_1029PM_CT, zone));
    // 1:29 PM on Dec 30 in Tokyo (UTC+9).
    expect(at(TOKYO)).toEqual(["Today: d e f", "Yesterday: c b", "Monday, Dec 28: a"]);
    // 9:59 AM on Dec 30 in India (UTC+5:30); 20:00Z is already 1:30 AM there.
    expect(at(KOLKATA)).toEqual(["Today: e f", "Yesterday: d c b", "Monday, Dec 28: a"]);
    // 4:29 AM on Dec 30 in UTC.
    expect(at("UTC")).toEqual(["Today: f", "Yesterday: e d c b", "Monday, Dec 28: a"]);
    // 8:29 PM on Dec 29 in Los Angeles (UTC-8).
    // 07:00Z is still 11:00 PM on Dec 28 there.
    expect(at(LOS_ANGELES)).toEqual(["Today: d e f", "Yesterday: c b a"]);
    // 10:29 PM on Dec 29 in Chicago (UTC-6).
    expect(at(CHICAGO)).toEqual(["Today: c d e f", "Yesterday: b a"]);
  });

  it("keeps the 23-hour spring-forward day in one group, and Yesterday the next day", () => {
    // Mar 8, 2026 in Chicago: 00:00 CST is 06:00Z, 23:59:59.999 CDT is 04:59:59.999Z.
    const start = post("start", ms("2026-03-08T06:00:00.000Z"));
    const end = post("end", ms("2026-03-09T04:59:59.999Z"));
    const eve = post("eve", ms("2026-03-08T05:59:59.999Z"));
    const feed = [start, end, eve];
    const late = groupPulseByLocalDay(feed, ms("2026-03-09T04:30:00Z"), CHICAGO);
    expect(read(late)).toEqual(["Today: start end", "Yesterday: eve"]);
    // 12:00 AM CDT on Mar 9 is 05:00Z: 23 hours after the day began.
    const next = groupPulseByLocalDay(feed, ms("2026-03-09T05:00:00.000Z"), CHICAGO);
    expect(read(next)).toEqual(["Yesterday: end start", "Saturday, Mar 7: eve"]);
    // 24 hours after Mar 8 began is 1:00 AM on Mar 9, not still Mar 8.
    const dayLater = groupPulseByLocalDay(feed, start.createdAt + 86_400_000, CHICAGO);
    expect(read(dayLater)).toEqual(["Yesterday: end start", "Saturday, Mar 7: eve"]);
  });

  it("keeps the 25-hour fall-back day in one group, and Yesterday the next day", () => {
    // Nov 1, 2026 in Chicago: 00:00 CDT is 05:00Z, 23:59:59.999 CST is 05:59:59.999Z.
    const start = post("start", ms("2026-11-01T05:00:00.000Z"));
    const end = post("end", ms("2026-11-02T05:59:59.999Z"));
    const feed = [start, end];
    // 24 hours after the day began it is still Nov 1 (11:00 PM CST).
    const stillToday = groupPulseByLocalDay(feed, start.createdAt + 86_400_000, CHICAGO);
    expect(read(stillToday)).toEqual(["Today: start end"]);
    const next = groupPulseByLocalDay(feed, ms("2026-11-02T06:00:00.000Z"), CHICAGO);
    expect(read(next)).toEqual(["Yesterday: end start"]);
    // Late on Nov 2, more than 24 hours after `end`'s morning: still Yesterday.
    const lateNext = groupPulseByLocalDay(feed, ms("2026-11-03T05:30:00Z"), CHICAGO);
    expect(read(lateNext)).toEqual(["Yesterday: end start"]);
  });

  it("rolls Yesterday over a month and a year, and names the year on an older day", () => {
    // 9:00 AM on Jan 1, 2027 in Chicago.
    const now = ms("2027-01-01T15:00:00Z");
    const feed = [
      post("dec30", ms("2026-12-30T18:00:00Z")),
      post("jan1", ms("2027-01-01T14:00:00Z")),
      post("dec31", ms("2026-12-31T18:00:00Z")),
    ];
    expect(read(groupPulseByLocalDay(feed, now, CHICAGO))).toEqual([
      "Today: jan1",
      "Yesterday: dec31",
      "Wednesday, Dec 30, 2026: dec30",
    ]);
    // Mar 1 after a leap day and after a common February.
    const leap = groupPulseByLocalDay([post("feb29", ms("2028-02-29T18:00:00Z"))], ms("2028-03-01T18:00:00Z"), CHICAGO);
    expect(read(leap)).toEqual(["Yesterday: feb29"]);
    const common = groupPulseByLocalDay(
      [post("feb28", ms("2027-02-28T18:00:00Z")), post("feb27", ms("2027-02-27T18:00:00Z"))],
      ms("2027-03-01T18:00:00Z"),
      CHICAGO,
    );
    expect(read(common)).toEqual(["Yesterday: feb28", "Saturday, Feb 27: feb27"]);
  });

  it("skips days with no posts and sorts unsorted input newest day first", () => {
    const feed = [
      post("dec24", ms("2026-12-24T18:00:00Z")),
      post("dec27 early", ms("2026-12-27T15:00:00Z")),
      post("today late", ms("2026-12-30T03:00:00Z")),
      post("dec27 late", ms("2026-12-28T03:00:00Z")),
      post("today early", ms("2026-12-29T15:00:00Z")),
    ];
    const days = groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO);
    expect(read(days)).toEqual([
      // Today keeps the backend's order, not time order.
      "Today: today late today early",
      "Sunday, Dec 27: dec27 late dec27 early",
      "Thursday, Dec 24: dec24",
    ]);
    expect(days.groups.map((g) => g.key)).toEqual(["today", "2026-12-27", "2026-12-24"]);
  });

  it("keeps the backend's order for equal timestamps on an earlier day", () => {
    const same = ms("2026-12-28T18:00:00Z");
    const feed = [
      post("z", same),
      post("a", same),
      post("newer", same + 1),
      post("m", same),
    ];
    expect(read(groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO))).toEqual(["Yesterday: newer z a m"]);
  });

  it("files a post with no usable timestamp under Date unavailable, never under Today", () => {
    const feed = [
      post("zero", 0),
      post("today", ms("2026-12-29T18:00:00Z")),
      post("negative", -1),
      post("nan", Number.NaN),
      post("infinite", Number.POSITIVE_INFINITY),
      post("past the Date range", 8.64e15 + 1),
      // Unix seconds, not ms: grouped as written (Jan 21, 1970), never multiplied.
      post("seconds", 1_798_604_940),
      post("missing", undefined as unknown as number),
      post("yesterday", ms("2026-12-28T18:00:00Z")),
    ];
    const days = groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO);
    expect(read(days)).toEqual([
      "Today: today",
      "Yesterday: yesterday",
      "Wednesday, Jan 21, 1970: seconds",
      `${DATE_UNAVAILABLE_LABEL}: zero negative nan infinite past the Date range missing`,
    ]);
    expect(days.groups.at(-1)).toMatchObject({ kind: "undated", key: "undated", start: 3 });
  });

  it("keeps a post dated on a later day in Today, in the backend's order", () => {
    const feed = [
      post("a", ms("2026-12-29T18:00:00Z")),
      post("tomorrow", ms("2026-12-30T18:00:00Z")),
      post("next year", ms("2027-06-01T18:00:00Z")),
      post("b", ms("2026-12-29T19:00:00Z")),
      post("old", ms("2026-12-28T18:00:00Z")),
    ];
    const days = groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO);
    expect(read(days)).toEqual(["Today: a tomorrow next year b", "Yesterday: old"]);
    expect(days.groups.map((g) => g.kind)).toEqual(["today", "day"]);
  });

  it("returns every post exactly once and leaves the input alone", () => {
    const feed = Object.freeze([
      Object.freeze(post("old", ms("2026-12-27T18:00:00Z"))),
      Object.freeze(post("undated", 0)),
      Object.freeze(post("today", ms("2026-12-29T18:00:00Z"))),
      Object.freeze(post("alert", ms("2026-12-28T18:00:00Z"), { weatherAlertActive: true })),
      Object.freeze(post("yesterday", ms("2026-12-28T19:00:00Z"))),
    ]);
    const before = feed.map((p) => p.id);
    const days = groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO);
    expect(feed.map((p) => p.id)).toEqual(before);
    expect(ids(days)).toEqual(["alert", "today", "yesterday", "old", "undated"]);
    expect([...ids(days)].sort()).toEqual([...before].sort());
    // The very same post objects, not copies.
    expect(days.ordered.every((p) => feed.includes(p))).toBe(true);
    expect(days.groups.flatMap((g) => g.posts)).toEqual(days.ordered);
    expect(days.groups.map((g) => g.start)).toEqual([0, 1, 2, 3, 4]);
  });

  it("an empty feed has no groups", () => {
    expect(groupPulseByLocalDay([], NOW_1029PM_CT, CHICAGO)).toEqual({ ordered: [], groups: [] });
  });
});

describe("active weather alerts", () => {
  const alert = (id: string, iso: string, severity: string) =>
    post(id, ms(iso), { weatherKind: "alert", weatherSeverity: severity, weatherAlertActive: true });

  it("leads with an alert from an earlier day and keeps today's alerts at the top of Today", () => {
    const feed = [
      // The backend's pinned order: severity first, across days.
      alert("tornado today", "2026-12-29T20:00:00Z", "Extreme"),
      alert("flood yesterday", "2026-12-28T20:00:00Z", "Severe"),
      alert("wind today", "2026-12-29T15:00:00Z", "Minor"),
      alert("ice two days ago", "2026-12-27T20:00:00Z", "Minor"),
      post("news", ms("2026-12-29T19:00:00Z")),
      post("old news", ms("2026-12-28T19:00:00Z")),
    ];
    const days = groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO);
    expect(read(days)).toEqual([
      `${ACTIVE_ALERTS_LABEL}: flood yesterday ice two days ago`,
      `${TODAY_LABEL}: tornado today wind today news`,
      `${YESTERDAY_LABEL}: old news`,
    ]);
    expect(pulseTodayCount(days.groups)).toBe(3);
  });

  it("lifts today's active alert above posts the backend listed first", () => {
    const feed = [post("news", ms("2026-12-29T19:00:00Z")), alert("storm", "2026-12-29T15:00:00Z", "Severe")];
    expect(read(groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO))).toEqual(["Today: storm news"]);
  });

  it("groups an expired alert, or one from a backend without the flag, by its date", () => {
    const feed = [
      post("expired", ms("2026-12-28T20:00:00Z"), { weatherKind: "alert", weatherAlertActive: false }),
      // An older backend sends no flag; the generic kind alone is not proof it is active.
      post("no flag", ms("2026-12-28T21:00:00Z"), { weatherKind: "alert" }),
      post("news", ms("2026-12-29T19:00:00Z")),
    ];
    expect(read(groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO))).toEqual([
      "Today: news",
      "Yesterday: no flag expired",
    ]);
  });

  it("keeps an active alert with no usable date on top instead of under Date unavailable", () => {
    const feed = [post("news", ms("2026-12-29T19:00:00Z")), alert("undated", "x", "Severe")];
    expect(Number.isNaN(feed[1].createdAt)).toBe(true);
    expect(read(groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO))).toEqual([
      `${ACTIVE_ALERTS_LABEL}: undated`,
      "Today: news",
    ]);
  });
});

describe("pulseDayMarkers", () => {
  const markers = (feed: PulsePost[]) =>
    pulseDayMarkers(groupPulseByLocalDay(feed, NOW_1029PM_CT, CHICAGO).groups).map((m) =>
      m.kind === "heading" ? `${m.at} heading ${m.label}` : `${m.at} ${m.kind}`,
    );
  const today = (id: string) => post(id, ms("2026-12-29T18:00:00Z"));
  const yesterday = (id: string) => post(id, ms("2026-12-28T18:00:00Z"));
  const dec27 = (id: string) => post(id, ms("2026-12-27T18:00:00Z"));

  it("draws nothing for an empty feed or a feed that is all today", () => {
    expect(markers([])).toEqual([]);
    expect(markers([today("a"), today("b")])).toEqual([]);
  });

  it("draws the divider once, before the first earlier post, then each day's heading", () => {
    expect(markers([today("a"), today("b"), yesterday("c"), dec27("d"), post("e", 0)])).toEqual([
      "2 divider",
      "2 heading Yesterday",
      "3 heading Sunday, Dec 27",
      "4 heading Date unavailable",
    ]);
  });

  it("draws the empty-today line and no divider when nothing is dated today", () => {
    expect(markers([yesterday("c"), dec27("d")])).toEqual([
      "0 emptyToday",
      "0 heading Yesterday",
      "1 heading Sunday, Dec 27",
    ]);
    expect(markers([post("e", 0)])).toEqual(["0 emptyToday", "0 heading Date unavailable"]);
  });

  it("heads Active alerts and Today when an older alert leads", () => {
    const alert = post("alert", ms("2026-12-28T18:00:00Z"), { weatherAlertActive: true });
    expect(markers([alert, today("a"), yesterday("c")])).toEqual([
      "0 heading Active alerts",
      "1 heading Today",
      "2 divider",
      "2 heading Yesterday",
    ]);
    expect(markers([alert, yesterday("c")])).toEqual([
      "0 heading Active alerts",
      "1 emptyToday",
      "1 heading Yesterday",
    ]);
    // Only the alert: the empty-today line follows the last post.
    expect(markers([alert])).toEqual(["0 heading Active alerts", "1 emptyToday"]);
  });
});

// These run against the process's own zone (set TZ to try another): instants
// are built from local calendar parts, so the expectations hold in any zone.
describe("groupPulseByLocalDay in the runtime's zone", () => {
  const local = (y: number, m: number, d: number, h = 0, min = 0, s = 0, milli = 0) =>
    new Date(y, m - 1, d, h, min, s, milli).getTime();

  it("groups by the runtime's calendar when no zone is injected", () => {
    const now = local(2026, 12, 29, 22, 29);
    const feed = [
      post("start of day", local(2026, 12, 29)),
      post("evening", local(2026, 12, 29, 22, 28)),
      post("last ms of yesterday", local(2026, 12, 28, 23, 59, 59, 999)),
      post("yesterday noon", local(2026, 12, 28, 12)),
      post("sunday", local(2026, 12, 27, 12)),
      post("last year", local(2025, 12, 31, 12)),
      post("undated", 0),
    ];
    expect(read(groupPulseByLocalDay(feed, now))).toEqual([
      "Today: start of day evening",
      "Yesterday: last ms of yesterday yesterday noon",
      "Sunday, Dec 27: sunday",
      "Wednesday, Dec 31, 2025: last year",
      "Date unavailable: undated",
    ]);
  });

  it("agrees with the injected path for the runtime's own zone", () => {
    const zone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
    const now = local(2026, 12, 29, 22, 29);
    const feed = [
      post("a", local(2026, 12, 29)),
      post("b", local(2026, 12, 28, 23, 59, 59, 999)),
      post("c", local(2026, 3, 8, 12)),
      post("d", local(2026, 11, 1, 12)),
    ];
    expect(read(groupPulseByLocalDay(feed, now))).toEqual(read(groupPulseByLocalDay(feed, now, zone)));
  });

  it("splits at the runtime's midnight to the millisecond", () => {
    const midnight = local(2026, 12, 30);
    const feed = [post("before", midnight - 1), post("at", midnight)];
    expect(read(groupPulseByLocalDay(feed, midnight - 1))).toEqual(["Today: before at"]);
    expect(read(groupPulseByLocalDay(feed, midnight))).toEqual(["Today: at", "Yesterday: before"]);
  });
});

describe("usePulseClock", () => {
  const local = (y: number, m: number, d: number, h = 0, min = 0, s = 0) =>
    new Date(y, m - 1, d, h, min, s).getTime();

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("reads the local date and the runtime's zone", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 22, 29));
    const { result } = renderHook(() => usePulseClock());
    expect(result.current).toEqual({
      nowMs: local(2026, 12, 29, 22, 29),
      day: "2026-12-29",
      zone: new Intl.DateTimeFormat().resolvedOptions().timeZone,
    });
  });

  it("turns over at local midnight, once, and again the next midnight", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 23, 59, 50));
    let renders = 0;
    const { result } = renderHook(() => {
      renders += 1;
      return usePulseClock();
    });
    expect(result.current.day).toBe("2026-12-29");
    const first = renders;

    act(() => void vi.advanceTimersByTime(9_000));
    expect(result.current.day).toBe("2026-12-29");
    expect(renders).toBe(first);

    act(() => void vi.advanceTimersByTime(1_000));
    expect(result.current.day).toBe("2026-12-30");
    expect(result.current.nowMs).toBe(local(2026, 12, 30));
    expect(renders).toBe(first + 1);

    // A full quiet day later the timer set at midnight fires again.
    act(() => void vi.advanceTimersByTime(local(2026, 12, 31) - local(2026, 12, 30)));
    expect(result.current.day).toBe("2026-12-31");
    expect(renders).toBe(first + 2);
  });

  it("does not render again when a check finds the same day and zone", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 10));
    let renders = 0;
    const { result } = renderHook(() => {
      renders += 1;
      return usePulseClock();
    });
    const first = renders;
    const seen = result.current;
    vi.setSystemTime(local(2026, 12, 29, 18));
    act(() => {
      expect(recheckPulseClock()).toBe(false);
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(renders).toBe(first);
    expect(result.current).toBe(seen);
  });

  it("catches up when the window regains focus or shows again days later", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 10));
    const { result } = renderHook(() => usePulseClock());
    expect(result.current.day).toBe("2026-12-29");

    // Asleep: the clock jumps and no timer ran.
    vi.setSystemTime(local(2027, 1, 2, 9));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(result.current.day).toBe("2027-01-02");

    vi.setSystemTime(local(2027, 1, 3, 9));
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(result.current.day).toBe("2027-01-03");

    // And the midnight timer was set again from the new time.
    act(() => void vi.advanceTimersByTime(local(2027, 1, 4) - local(2027, 1, 3, 9)));
    expect(result.current.day).toBe("2027-01-04");
  });

  it("stays put while the document is hidden", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 10));
    const { result } = renderHook(() => usePulseClock());
    const hidden = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    vi.setSystemTime(local(2026, 12, 30, 10));
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(result.current.day).toBe("2026-12-29");
    hidden.mockReturnValue("visible");
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(result.current.day).toBe("2026-12-30");
  });

  it("notices a new time zone on the next check even on the same date", () => {
    // Real timers: the fake ones swap Intl for their own copy.
    const { result } = renderHook(() => usePulseClock());
    const before = result.current;
    expect(before.zone).not.toBe("Pacific/Auckland");
    const real = Intl.DateTimeFormat.prototype.resolvedOptions;
    vi.spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions").mockImplementation(function (
      this: Intl.DateTimeFormat,
    ) {
      return { ...real.call(this), timeZone: "Pacific/Auckland" };
    });
    act(() => {
      expect(recheckPulseClock()).toBe(true);
    });
    expect(result.current).not.toBe(before);
    expect(result.current.zone).toBe("Pacific/Auckland");
    // The same zone again is no change.
    const after = result.current;
    act(() => {
      expect(recheckPulseClock()).toBe(false);
    });
    expect(result.current).toBe(after);
  });

  it("serves every caller from one timer and clears it when the last one leaves", () => {
    vi.useFakeTimers();
    vi.setSystemTime(local(2026, 12, 29, 23, 59, 59));
    const a = renderHook(() => usePulseClock());
    const b = renderHook(() => usePulseClock());
    expect(vi.getTimerCount()).toBe(1);
    a.unmount();
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(1_000));
    expect(b.result.current.day).toBe("2026-12-30");
    b.unmount();
    expect(vi.getTimerCount()).toBe(0);

    // With no one listening, a new caller still starts on the current day.
    vi.setSystemTime(local(2027, 1, 5, 8));
    const c = renderHook(() => usePulseClock());
    expect(c.result.current.day).toBe("2027-01-05");
  });
});
