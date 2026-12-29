import { freeLeft } from "./api";
import { clockTime } from "./time";
import { useFreeRequests } from "./useFreeRequests";
import "./openrouter-free.css";

/** "37/50": free requests left today out of the day's limit, inside the
 * composer's model selector, only while a free OpenRouter model answers the
 * chat. */
export function FreeCount({ id, chat, busy }: { id?: string; chat: string; busy: boolean }) {
  const today = useFreeRequests(chat, busy);
  if (!today) return null;
  const { limit } = today;
  const left = freeLeft(today);
  return (
    <span
      id={id}
      role="img"
      className="free-count"
      data-low={left <= today.reserve || undefined}
      aria-label={`${left} of ${limit} free requests left today`}
      title={`Free requests today: ${left} / ${limit} left. Starts over at ${clockTime(today.resetAt)}.`}
    >
      {`${left}/${limit}`}
    </span>
  );
}
