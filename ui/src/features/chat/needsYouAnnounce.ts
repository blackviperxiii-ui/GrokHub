import type { NeedsYouNotice } from "../rail/NeedsYouCard";

/** Stable id for a Needs-you notice so arrivals can be announced once. */
export function noticeKey(notice: NeedsYouNotice): string {
  return `${notice.kind}:${notice.id}`;
}

/** Polite live-region line that names the pending question or confirm. */
export function announceLine(notice: NeedsYouNotice): string {
  return `Needs you: ${notice.title}`;
}

/**
 * Fresh announcement text for notices that arrived since `seen`.
 * Returns `text: null` when nothing new arrived (ordinary stream stays quiet).
 */
export function nextAnnounce(
  seen: ReadonlySet<string>,
  notices: readonly NeedsYouNotice[],
): { text: string | null; seen: Set<string> } {
  const current = new Set(notices.map(noticeKey));
  const fresh: string[] = [];
  for (const notice of notices) {
    if (!seen.has(noticeKey(notice))) fresh.push(announceLine(notice));
  }
  return {
    text: fresh.length > 0 ? fresh.join(". ") : null,
    seen: current,
  };
}
