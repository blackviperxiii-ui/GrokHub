import { freeLeft, type FreeRequests } from "./api";
import { clockTime } from "./time";
import "./openrouter-free.css";

/** Settings: what is left of today's free requests. The bar empties as they are
 * used. Nothing here can be changed. */
export function FreeMeter({ today }: { today: FreeRequests }) {
  const { limit, reserve } = today;
  const left = freeLeft(today);
  const full = Math.max(limit, 1);
  const atReserve = left > 0 && left <= reserve;
  return (
    <div className="free-meter">
      <p>
        Free requests today: <strong>{`${left} / ${limit}`}</strong> left
      </p>
      <meter aria-label="Free requests left today" min={0} max={full} low={reserve + 1} optimum={full} value={left}>
        {`${left} of ${limit} left`}
      </meter>
      <p className="note free-meter-facts">
        <span>Starts over at {clockTime(today.resetAt)}</span>
        <span>Saved for your own messages: {reserve}</span>
        <span>{`This minute: ${today.minuteUsed} of ${today.perMinute}`}</span>
      </p>
      {atReserve && <p className="note">Only your own messages use the rest of today. Background work waits.</p>}
      {!today.known && <p className="note">OpenRouter hasn't confirmed today's count yet.</p>}
    </div>
  );
}
