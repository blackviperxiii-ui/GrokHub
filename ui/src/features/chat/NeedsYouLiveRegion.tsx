import { useEffect, useRef, useState } from "react";
import type { NeedsYouNotice } from "../rail/NeedsYouCard";
import { nextAnnounce } from "./needsYouAnnounce";

export const NEEDS_YOU_ANNOUNCE_LABEL = "Needs you announcement";

/** Polite live region for new elicit / Needs-you notices. Does not move focus. */
export function NeedsYouLiveRegion({ notices }: { notices: readonly NeedsYouNotice[] }) {
  const [text, setText] = useState("");
  const seen = useRef(new Set<string>());
  const stamp = notices.map((n) => `${n.kind}:${n.id}:${n.title}`).join("|");

  useEffect(() => {
    const next = nextAnnounce(seen.current, notices);
    seen.current = next.seen;
    if (next.text !== null) setText(next.text);
  }, [stamp, notices]);

  return (
    <div
      className="needs-you-live"
      role="status"
      aria-live="polite"
      aria-atomic="true"
      aria-label={NEEDS_YOU_ANNOUNCE_LABEL}
    >
      {text}
    </div>
  );
}
