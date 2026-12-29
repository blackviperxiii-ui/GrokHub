import { clockTime } from "./time";
import { useFreeRequests } from "./useFreeRequests";
import "./openrouter-free.css";

/** "37/50" inside the composer's model selector, only while a free OpenRouter
 * model answers the chat. */
export function FreeCount({ id, chat, busy }: { id?: string; chat: string; busy: boolean }) {
  const today = useFreeRequests(chat, busy);
  if (!today) return null;
  const { used, limit } = today;
  return (
    <span
      id={id}
      role="img"
      className="free-count"
      data-low={limit - used <= today.reserve || undefined}
      aria-label={`${used} of ${limit} free requests used today`}
      title={`Free requests today: ${used} / ${limit}. Starts over at ${clockTime(today.resetAt)}.`}
    >
      {`${used}/${limit}`}
    </span>
  );
}
