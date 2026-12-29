import { useEffect, useEffectEvent, useState } from "react";
import { startPoll } from "../poll/startPoll";
import { freeRequests, type FreeRequests } from "./api";

/** How often the count is read while nothing else says it changed. */
export const FREE_POLL_MS = 15_000;

/** Today's count for `chat`, read again when a reply starts or ends (`busy`).
 * Null while unknown or when no free OpenRouter model answers the chat. */
export function useFreeRequests(chat: string, busy: boolean): FreeRequests | null {
  const [read, setRead] = useState<{ chat: string; today: FreeRequests | null } | null>(null);
  const look = useEffectEvent((from: string) => {
    freeRequests(from).then(
      (today) => setRead({ chat: from, today }),
      () => undefined,
    );
  });
  useEffect(() => {
    look(chat);
    return startPoll(() => look(chat), { intervalMs: FREE_POLL_MS });
  }, [chat, busy]);
  return read?.chat === chat ? read.today : null;
}
